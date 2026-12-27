//! What the composer's slash commands do in a room: moderation, the
//! per-room profile, direct chats, bulk delete and server ACLs. The rules are
//! in `moderation`, `server_acl`, `direct` and `slash_commands`; this is the
//! Matrix glue.
//!
//! A child module of `service` like `membership`, to reach `Core`'s internals.

use std::collections::HashSet;
use std::path::PathBuf;
use web_time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt as _;
use matrix_sdk::deserialized_responses::{RawSyncOrStrippedState, TimelineEvent};
use matrix_sdk::room::MessagesOptions;
use matrix_sdk::ruma::api::client::membership::invite_user::{self, v3::InviteUserId};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::room::member::{MembershipState, RoomMemberEventContent};
use matrix_sdk::ruma::events::room::server_acl::RoomServerAclEventContent;
use matrix_sdk::ruma::events::{AnyGlobalAccountDataEventContent, StateEventType, SyncStateEvent};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedMxcUri, RoomId, UInt, UserId};
use matrix_sdk::{Client, Room, RoomMemberships};
use tracing::warn;

use super::{Core, CoreFuture};
use crate::account_lists;
use crate::direct::{self, DIRECT_EVENT, DirectMap, MemberFacts};
use crate::encryption_service::with_backed_up_keys;
use crate::moderation::{
    MAX_REDACT_PAGES, ModerationAction, ModerationReport, PastEvent, REDACT_PAGE_SIZE,
    RedactFilter, redaction_summary, select_for_redaction,
};
use crate::profile::ImageUpload;
use crate::room_settings::server_content;
use crate::server_acl::{self, SERVER_ACL_EVENT, ServerAcl};
use crate::slash_commands::{AclChange, Targets, users_on_servers};

/// Times a request is repeated when the server asks to slow down.
const RATE_LIMIT_RETRIES: u32 = 5;

/// Requests of a run that are under way at the same time.
const AT_ONCE: usize = 4;

/// The new picture of the user in one room.
#[derive(Clone, Debug)]
pub enum RoomAvatar {
    /// A picture that is on the server already (`mxc://…`).
    Mxc(String),
    /// A picture file to upload.
    File(PathBuf),
}

/// How a bulk delete went; [`RedactReport::summary`] is the line to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedactReport {
    pub deleted: usize,
    pub failed: usize,
    /// The walk through the history stopped before reaching the start.
    pub incomplete: bool,
}

impl RedactReport {
    pub fn summary(&self) -> String {
        redaction_summary(self.deleted, self.failed, self.incomplete)
    }
}

impl Core {
    /// Invites, kicks, bans or unbans the people in `targets`, a few at a time,
    /// and says how it went for each. Servers stand for everybody the room
    /// knows on them, apart from the user.
    pub fn moderate_users(
        &self,
        room_id: String,
        action: ModerationAction,
        targets: Targets,
        reason: Option<String>,
    ) -> CoreFuture<ModerationReport> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let reason = reason.filter(|reason| !reason.trim().is_empty());
            let mut users = targets.users;
            if !targets.servers.is_empty() {
                for user in people_on_servers(&room, &targets.servers, action).await? {
                    if !users.contains(&user) {
                        users.push(user);
                    }
                }
            }
            let report = moderate(&room, action, users, reason.as_deref()).await;
            core.reload_members(&room_id);
            Ok(report)
        })
    }

    /// Changes the user's name in this room only.
    pub fn set_own_room_name(&self, room_id: String, name: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let name = name.trim().to_owned();
            if name.is_empty() {
                bail!(diddy_i18n::t!("Give the name to use in this room."));
            }
            room.set_own_member_display_name(Some(name))
                .await
                .map_err(|err| anyhow!(failure_text(&err)))
                .context(diddy_i18n::t!("Could not change your name in this room"))?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    /// Changes the user's picture in this room only.
    pub fn set_own_room_avatar(&self, room_id: String, avatar: RoomAvatar) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let uri: OwnedMxcUri = match avatar {
                RoomAvatar::Mxc(uri) => {
                    let uri = OwnedMxcUri::from(uri.trim());
                    if !uri.is_valid() {
                        bail!(diddy_i18n::t!(
                            "That is not a valid picture address, like mxc://example.org/abc."
                        ));
                    }
                    uri
                }
                RoomAvatar::File(path) => {
                    let image =
                        crate::tasks::task::spawn_blocking(move || ImageUpload::read(&path))
                            .await
                            .map_err(crate::tasks::error)
                            .context("reading the picture was interrupted")?
                            .map_err(anyhow::Error::msg)?;
                    let mime: mime::Mime = image.mime.parse().context("invalid image type")?;
                    client
                        .media()
                        .upload(&mime, image.data, None)
                        .await
                        .map_err(crate::tasks::error)
                        .context(diddy_i18n::t!("Could not upload the picture."))?
                        .content_uri
                }
            };
            let mut content = own_member_content(&room).await?;
            content.avatar_url = Some(uri);
            room.send_state_event_for_key(room.own_user_id(), content)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not change your picture in this room"))?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    /// Makes the room a direct chat (with whoever has been in it longest) or a
    /// room again, by editing `m.direct`. Resolves to the other person for a
    /// direct chat.
    pub fn set_room_direct(&self, room_id: String, direct: bool) -> CoreFuture<Option<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let own = room.own_user_id().to_string();
            let current = direct_map(&client).await?;
            let (changed, partner) = if direct {
                let members = room
                    .members(RoomMemberships::empty())
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!("Could not read the members of the room."))?;
                let facts: Vec<MemberFacts> = members
                    .iter()
                    .map(|member| MemberFacts {
                        user_id: member.user_id().to_string(),
                        joined: *member.membership() == MembershipState::Join,
                        since: member.event().timestamp().map(u64::from),
                    })
                    .collect();
                let Some(partner) = direct::guess_partner(&facts, &own) else {
                    bail!(diddy_i18n::t!(
                        "There is nobody else in this room to chat with."
                    ));
                };
                (
                    direct::mark_direct(&current, &room_id, &partner),
                    Some(partner),
                )
            } else {
                (direct::unmark_direct(&current, &room_id), None)
            };
            if changed != current {
                save_direct_map(&client, &changed).await?;
            }
            wait_for_direct(&room, direct).await;
            core.emit_room_state(&client).await;
            Ok(partner)
        })
    }

    /// `/startdm`: opens the direct chat with one person, creating it if
    /// needed, or starts a new group chat with several. Resolves to the room id.
    pub fn start_direct_chat(&self, users: Vec<String>) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client
                .user_id()
                .map(ToString::to_string)
                .unwrap_or_default();
            let invitees = direct::dm_invitees(&users, &own)
                .iter()
                .map(|user| {
                    UserId::parse(user.as_str()).map_err(|_| {
                        anyhow!(diddy_i18n::t!(
                            "{{user}} is not a valid Matrix ID.",
                            user = user
                        ))
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let existing = match invitees.as_slice() {
                [] => bail!(diddy_i18n::t!("You cannot start a chat with yourself.")),
                [user] => client.get_dm_room(user),
                _ => None,
            };
            let room = match existing {
                Some(room) => room,
                None => {
                    let allowed = std::future::ready(Ok(()));
                    super::membership::create_dm(&client, invitees, true, allowed).await?
                }
            };
            // The room list only refreshes on the next sync; the UI wants to
            // select the room right away.
            core.emit_room_state(&client).await;
            Ok(room.room_id().to_string())
        })
    }

    /// Deletes the recent messages of the given people for everyone.
    pub fn redact_user_messages(
        &self,
        room_id: String,
        targets: Targets,
        past_ms: u64,
        event_types: Vec<String>,
        reason: Option<String>,
    ) -> CoreFuture<RedactReport> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let own = room.own_user_id().to_owned();
            let levels = room.power_levels_or_default().await;
            let only_own =
                targets.servers.is_empty() && targets.users.iter().all(|user| user == own.as_str());
            if !only_own && !levels.user_can_redact_event_of_other(&own) {
                bail!(diddy_i18n::t!(
                    "You are not allowed to delete other people's messages in this room."
                ));
            }
            let mut users = targets.users;
            if !targets.servers.is_empty() {
                let known = room
                    .members(RoomMemberships::empty())
                    .await
                    .map_err(crate::tasks::error)?;
                let known = known.iter().map(|member| member.user_id().as_str());
                users.extend(users_on_servers(known, &targets.servers));
                users.sort();
                users.dedup();
            }
            let filter = RedactFilter {
                users,
                since: now_ms().saturating_sub(past_ms),
                event_types,
            };
            let reason = reason.filter(|reason| !reason.trim().is_empty());
            let mut report = RedactReport {
                deleted: 0,
                failed: 0,
                incomplete: true,
            };
            let mut from: Option<String> = None;
            let mut asked = HashSet::new();
            for _ in 0..MAX_REDACT_PAGES {
                let mut options = MessagesOptions::backward();
                options.from = from.clone();
                options.limit = UInt::from(REDACT_PAGE_SIZE);
                let page = room
                    .messages(options)
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!("Could not read the history of the room."))?;
                let is_last = page.chunk.is_empty() || page.end.is_none();
                // A locked message does not say what kind it is.
                let chunk = if filter.event_types.is_empty() {
                    page.chunk
                } else {
                    with_backed_up_keys(&room, page.chunk, &mut asked).await
                };
                let events: Vec<PastEvent> = chunk.iter().filter_map(past_event).collect();
                let selection = select_for_redaction(&events, &filter);
                let ids = selection.event_ids.iter();
                let ids = ids.filter_map(|id| EventId::parse(id).ok()).collect();
                for deleted in redact_each(&room, ids, reason.as_deref()).await {
                    if deleted {
                        report.deleted += 1;
                    } else {
                        report.failed += 1;
                    }
                }
                if selection.reached_start || is_last {
                    report.incomplete = false;
                    break;
                }
                from = page.end;
            }
            Ok(report)
        })
    }

    /// The room's server ACL; the open list for a room without one.
    pub fn server_acl(&self, room_id: String) -> CoreFuture<ServerAcl> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            Ok(read_acl(&room).await?.unwrap_or_else(ServerAcl::open))
        })
    }

    /// Changes the room's server ACL and resolves to the new list. Refuses a
    /// list that would block the user's own server.
    pub fn change_server_acl(&self, room_id: String, change: AclChange) -> CoreFuture<ServerAcl> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let levels = room.power_levels_or_default().await;
            if !levels.user_can_send_state(room.own_user_id(), StateEventType::RoomServerAcl) {
                bail!(diddy_i18n::t!(
                    "You are not allowed to change the server list of this room."
                ));
            }
            let current = read_acl(&room).await?;
            let acl = server_acl::apply_change(current.as_ref(), &change);
            server_acl::check(&acl, room.own_user_id().server_name().as_str())
                .map_err(anyhow::Error::msg)?;
            let content = RoomServerAclEventContent::new(
                acl.allow_ip_literals,
                acl.allow.clone(),
                acl.deny.clone(),
            );
            room.send_state_event(content)
                .await
                .map_err(|err| anyhow!(failure_text(&err)))
                .context(diddy_i18n::t!("Could not change the server list"))?;
            Ok(acl)
        })
    }
}

fn joined_room(client: &Client, room_id: &str) -> Result<Room> {
    let id = RoomId::parse(room_id)?;
    client.get_room(&id).context("unknown room")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Makes `request` for each of `targets`, a few at a time, as each takes a
/// round trip. The answers are in the order of the targets.
async fn each<T, F: Future>(targets: Vec<T>, request: impl Fn(T) -> F) -> Vec<F::Output> {
    futures_util::stream::iter(targets)
        .map(request)
        .buffered(AT_ONCE)
        .collect()
        .await
}

/// Does `action` to each of `users`.
async fn moderate(
    room: &Room,
    action: ModerationAction,
    users: Vec<String>,
    reason: Option<&str>,
) -> ModerationReport {
    let answers = each(users, |user| async move {
        let result = with_retry(|| apply(room, action, &user, reason)).await;
        (user, result)
    });
    let mut report = ModerationReport::default();
    for (user, result) in answers.await {
        match result {
            Ok(()) => report.done.push(user),
            Err(err) => report.failed.push((user, failure_text(&err))),
        }
    }
    report
}

/// Deletes the messages `ids` and says for each whether it worked.
async fn redact_each(room: &Room, ids: Vec<OwnedEventId>, reason: Option<&str>) -> Vec<bool> {
    let answers = each(ids, |id| async move {
        let result = with_retry(|| room.redact(&id, reason, None)).await;
        if let Err(err) = &result {
            warn!("deleting {id} failed: {err:#}");
        }
        result.is_ok()
    });
    answers.await
}

/// One request of a moderation run.
pub(super) async fn apply(
    room: &Room,
    action: ModerationAction,
    user: &str,
    reason: Option<&str>,
) -> matrix_sdk::Result<()> {
    let user_id = UserId::parse(user).map_err(|_| {
        matrix_sdk::Error::UnknownError(
            anyhow!(diddy_i18n::t!(
                "{{user}} is not a valid Matrix ID.",
                user = user
            ))
            .into(),
        )
    })?;
    match action {
        ModerationAction::Invite => {
            let mut recipient = InviteUserId::new(user_id);
            recipient.reason = reason.map(str::to_owned);
            let request =
                invite_user::v3::Request::new(room.room_id().to_owned(), recipient.into());
            room.client().send(request).await?;
            Ok(())
        }
        // Taking back an invite is a kick.
        ModerationAction::Disinvite | ModerationAction::Kick => {
            room.kick_user(&user_id, reason).await
        }
        ModerationAction::Ban => room.ban_user(&user_id, reason).await,
        ModerationAction::Unban => room.unban_user(&user_id, reason).await,
    }
}

/// Who the room knows on `servers` that `action` is for.
async fn people_on_servers(
    room: &Room,
    servers: &[String],
    action: ModerationAction,
) -> Result<Vec<String>> {
    let members = room
        .members(RoomMemberships::empty())
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not read the members of the room."))?;
    let own = room.own_user_id();
    let wanted: Vec<&str> = members
        .iter()
        .filter(|member| member.user_id() != own)
        .filter(|member| {
            let state = member.membership();
            match action {
                ModerationAction::Kick | ModerationAction::Disinvite => matches!(
                    state,
                    MembershipState::Join | MembershipState::Invite | MembershipState::Knock
                ),
                ModerationAction::Ban => *state != MembershipState::Ban,
                ModerationAction::Unban => *state == MembershipState::Ban,
                ModerationAction::Invite => *state == MembershipState::Leave,
            }
        })
        .map(|member| member.user_id().as_str())
        .collect();
    Ok(users_on_servers(wanted, servers))
}

/// The user's own member event, to change one field of it.
async fn own_member_content(room: &Room) -> Result<RoomMemberEventContent> {
    let own = room.own_user_id();
    let event = room
        .get_state_event_static_for_key::<RoomMemberEventContent, _>(own)
        .await
        .map_err(crate::tasks::error)?;
    let Some(RawSyncOrStrippedState::Sync(raw)) = event else {
        bail!(diddy_i18n::t!(
            "Your membership of this room is not known yet."
        ));
    };
    Ok(match raw.deserialize()? {
        SyncStateEvent::Original(original) => original.content,
        SyncStateEvent::Redacted(redacted) => {
            RoomMemberEventContent::new(redacted.content.membership)
        }
    })
}

/// Asked from the server: sync does not bring this event, so the store has no
/// list even in a room with one, and a change would replace the real list.
async fn read_acl(room: &Room) -> Result<Option<ServerAcl>> {
    let content = server_content(&room.client(), room, SERVER_ACL_EVENT)
        .await
        .context(diddy_i18n::t!(
            "Could not load the server list of the room."
        ))?;
    server_acl::from_content(&content)
}

/// Asked from the server: the whole list is written back, so a direct chat
/// that sync has not brought yet would be lost. One that cannot be read is an
/// error for the same reason.
///
/// Not a [`Core::change_account_list`]: its IDs would be a person with rooms
/// here, and other clients would no longer read the list.
async fn direct_map(client: &Client) -> Result<DirectMap> {
    let content = account_lists::fetch(client, DIRECT_EVENT)
        .await
        .and_then(|content| direct::from_content(&content))
        .context(diddy_i18n::t!("Could not load the list of direct chats."))?;
    Ok(content)
}

async fn save_direct_map(client: &Client, map: &DirectMap) -> Result<()> {
    let content = Raw::new(map)?.cast_unchecked::<AnyGlobalAccountDataEventContent>();
    client
        .account()
        .set_account_data_raw(DIRECT_EVENT.into(), content)
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not save the list of direct chats."))?;
    Ok(())
}

/// Sync reports the changed list a moment later; the room list should show it.
async fn wait_for_direct(room: &Room, direct: bool) {
    for _ in 0..50 {
        if room.is_direct().await.ok() == Some(direct) {
            return;
        }
        crate::tasks::time::sleep(Duration::from_millis(100)).await;
    }
}

/// An event of a history page, as far as `/delete` needs it.
fn past_event(event: &TimelineEvent) -> Option<PastEvent> {
    let raw = event.raw();
    Some(PastEvent {
        event_id: raw.get_field::<String>("event_id").ok()??,
        sender: raw.get_field::<String>("sender").ok()??,
        timestamp: raw.get_field::<u64>("origin_server_ts").ok()??,
        event_type: raw.get_field::<String>("type").ok()??,
        is_state: raw
            .get_field::<serde_json::Value>("state_key")
            .ok()
            .flatten()
            .is_some(),
        is_redacted: raw
            .get_field::<serde_json::Value>("unsigned")
            .ok()
            .flatten()
            .is_some_and(|unsigned| unsigned.get("redacted_because").is_some()),
    })
}

/// Repeats a request that the server rate limits.
async fn with_retry<T, E, F, Fut>(mut request: F) -> Result<T, matrix_sdk::Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    matrix_sdk::Error: From<E>,
{
    let mut attempt = 0;
    loop {
        let err = match request().await {
            Ok(value) => return Ok(value),
            Err(err) => matrix_sdk::Error::from(err),
        };
        let limited = matches!(
            err.client_api_error_kind(),
            Some(ErrorKind::LimitExceeded(_))
        );
        if !limited || attempt >= RATE_LIMIT_RETRIES {
            return Err(err);
        }
        attempt += 1;
        crate::tasks::time::sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
    }
}

/// What to tell the user about a failed request.
fn failure_text(err: &matrix_sdk::Error) -> String {
    match err.client_api_error_kind() {
        Some(ErrorKind::Forbidden) => {
            diddy_i18n::t!("You are not allowed to do that in this room.").to_owned()
        }
        Some(ErrorKind::LimitExceeded(_)) => {
            diddy_i18n::t!("The server is limiting requests; try again in a moment.").to_owned()
        }
        _ => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use matrix_sdk::ruma::room_id;
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use matrix_sdk::test_utils::wiremock::matchers::path_regex;
    use matrix_sdk::test_utils::wiremock::{Mock, Request, ResponseTemplate};
    use serde_json::{Value, json};

    use super::*;

    #[tokio::test]
    async fn a_run_sends_four_requests_at_once_and_keeps_the_order() {
        let (active, peak) = (Cell::new(0), Cell::new(0));
        let answers = each((0..10).collect(), |number: usize| {
            let (active, peak) = (&active, &peak);
            async move {
                active.set(active.get() + 1);
                peak.set(peak.get().max(active.get()));
                // The later ones are answered first.
                for _ in number..10 {
                    tokio::task::yield_now().await;
                }
                active.set(active.get() - 1);
                number
            }
        });
        assert_eq!(answers.await, (0..10).collect::<Vec<_>>());
        assert_eq!(peak.get(), AT_ONCE);
    }

    #[tokio::test]
    async fn everybody_gets_their_line_in_the_report() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!r:example.org");
        let room = server.sync_joined_room(&client, room_id).await;
        // The admins cannot be removed.
        Mock::given(path_regex("/kick$"))
            .respond_with(|request: &Request| {
                let body: Value = request.body_json().unwrap();
                if body["user_id"].as_str().unwrap().starts_with("@admin") {
                    let refusal = json!({ "errcode": "M_FORBIDDEN", "error": "no" });
                    return ResponseTemplate::new(403).set_body_json(refusal);
                }
                ResponseTemplate::new(200).set_body_json(json!({}))
            })
            .mount(server.server())
            .await;
        let users = ["@a:x", "@admin1:x", "@b:x", "@c:x", "@admin2:x", "@d:x"];
        let users = users.map(str::to_owned).to_vec();
        let report = moderate(&room, ModerationAction::Kick, users, None).await;
        assert_eq!(report.done, ["@a:x", "@b:x", "@c:x", "@d:x"]);
        let failed: Vec<_> = report.failed.iter().map(|(user, _)| user).collect();
        assert_eq!(failed, ["@admin1:x", "@admin2:x"]);
    }

    #[tokio::test]
    async fn a_message_that_cannot_be_deleted_stops_no_other() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!r:example.org");
        let room = server.sync_joined_room(&client, room_id).await;
        // The room has never heard of the third one.
        for (path, status, body) in [
            (
                "/redact/.*gone",
                404_u16,
                json!({ "errcode": "M_NOT_FOUND", "error": "no" }),
            ),
            ("/redact/.*old", 200, json!({ "event_id": "$redaction" })),
        ] {
            Mock::given(path_regex(path))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(server.server())
                .await;
        }
        let ids = ["$old1", "$old2", "$gone", "$old3", "$old4", "$old5"];
        let ids = ids.map(|id| EventId::parse(id).unwrap()).to_vec();
        assert_eq!(
            redact_each(&room, ids, None).await,
            [true, true, false, true, true, true]
        );
    }

    /// Sync never asks for the event, so the store says "no list" for every
    /// room. `/acl deny` then wrote a new list over the one with the bans.
    #[tokio::test]
    async fn the_server_list_comes_from_the_server_not_from_the_store() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        let event = StateEventType::RoomServerAcl;
        {
            let _bans = server
                .mock_get_room_state_event(&event, "")
                .ok_json(json!({
                    "allow": ["*"],
                    "deny": ["evil.example"],
                    "allow_ip_literals": false,
                }))
                .mount_as_scoped()
                .await;
            let acl = read_acl(&room).await.unwrap().unwrap();
            assert_eq!(acl.deny, ["evil.example"]);
            assert!(!acl.allow_ip_literals);
        }
        {
            let _none = server
                .mock_get_room_state_event(&event, "")
                .error_not_found()
                .mount_as_scoped()
                .await;
            assert_eq!(read_acl(&room).await.unwrap(), None);
        }
        // Not "no list": nothing may be written after this.
        let _down = server
            .mock_get_room_state_event(&event, "")
            .error_unrecognized()
            .mount_as_scoped()
            .await;
        assert!(read_acl(&room).await.is_err());
    }

    /// A direct chat started on the phone a moment ago is not in the store.
    /// `/converttodm` then wrote the list back without it.
    #[tokio::test]
    async fn direct_chats_that_have_not_synced_yet_are_kept() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let list = json!({ "@bob:example.org": ["!new:example.org"] });
        {
            let _list = server
                .mock_get_global_account_data(client.user_id().unwrap(), &DIRECT_EVENT.into())
                .ok_json(list.clone())
                .mount_as_scoped()
                .await;
            let current = direct_map(&client).await.unwrap();
            assert_eq!(serde_json::to_value(&current).unwrap(), list);
        }
        {
            let _none = server
                .mock_get_global_account_data(client.user_id().unwrap(), &DIRECT_EVENT.into())
                .respond_with_code_and_json(
                    404,
                    json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }),
                )
                .mount_as_scoped()
                .await;
            assert_eq!(direct_map(&client).await.unwrap(), DirectMap::new());
        }
        let _down = server
            .mock_get_global_account_data(client.user_id().unwrap(), &DIRECT_EVENT.into())
            .error500()
            .mount_as_scoped()
            .await;
        assert!(direct_map(&client).await.is_err());
    }
}
