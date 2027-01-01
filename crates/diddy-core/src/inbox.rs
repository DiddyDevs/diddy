use std::collections::HashMap;

use diddy_i18n::t;
use futures_util::stream::{self, StreamExt as _};
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::ruma::api::client::push::get_notifications;
use matrix_sdk::ruma::{OwnedRoomId, OwnedUserId, RoomId, UserId, push::Action, serde::Raw};
use matrix_sdk::{Room, RoomState};
use serde_json::Value;

use crate::message_actions::raw_quote_text;
use crate::retention::event_expired;
use crate::service::{Core, CoreFuture};
use crate::state_text::RoomChange;
use crate::timeline::{MemberProfile, member_profiles};
use crate::trust::{self, TrustWarning};

const PAGE_SIZE: u32 = 24;
/// Notifications and rooms looked up at the same time.
const CONCURRENT_LOOKUPS: usize = 8;

/// One entry of [`NotificationFeed`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxNotification {
    pub room_id: String,
    pub room_name: String,
    pub event_id: String,
    pub sender_id: String,
    /// Display name in the room, else the localpart of the user id.
    pub sender_name: String,
    /// Milliseconds since the epoch (when the event was sent).
    pub timestamp_ms: u64,
    /// The message body without reply fallback, or what stands for anything
    /// else ("Photo: cat.png", "Encrypted message", …).
    pub body: PreviewText,
    /// The user has a read receipt at or after this event.
    pub is_read: bool,
    /// A mention or keyword hit (the push rule set the highlight tweak).
    pub is_highlight: bool,
    pub trust: Option<TrustWarning>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationFeed {
    /// Newest first, as the server lists them.
    pub notifications: Vec<InboxNotification>,
    /// Pass back as `from` to load the next page; `None` at the end.
    pub next_token: Option<String>,
}

impl Core {
    pub fn notifications_feed(
        &self,
        from: Option<String>,
        only_highlight: bool,
    ) -> CoreFuture<NotificationFeed> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut request = get_notifications::v3::Request::new();
            request.from = from;
            request.limit = Some(PAGE_SIZE.into());
            request.only = only_highlight.then(|| "highlight".to_owned());
            let response = client.send(request).await.map_err(crate::tasks::error)?;

            // Decrypting may ask the key backup, so one slow event must not
            // hold up the others; their order stays.
            let events: Vec<_> = stream::iter(response.notifications)
                .filter_map(|notification| {
                    let room = client
                        .get_room(&notification.room_id)
                        .filter(|room| room.state() == RoomState::Joined);
                    std::future::ready(room.map(|room| (room, notification)))
                })
                .map(|(room, notification)| async move {
                    let event = loaded(&room, &notification).await?;
                    Some((room, notification, event))
                })
                .buffered(CONCURRENT_LOOKUPS)
                .filter_map(std::future::ready)
                .collect()
                .await;
            let mut found = HashMap::new();
            for (room, ..) in &events {
                found.insert(room.room_id().to_owned(), room.clone());
            }
            let cutoffs = core.retention_cutoffs(found.into_values().collect()).await;
            let events: Vec<_> = events
                .into_iter()
                .filter(|(room, _, (event, _))| {
                    !event_expired(event, cutoffs.get(room.room_id().as_str()).copied())
                })
                .collect();
            // A page often holds several notifications of one room: its name
            // and its senders' names are looked up once for all of them.
            let by_room = senders_by_room(
                events
                    .iter()
                    .map(|(room, _, (event, _))| (room.room_id(), event)),
            );
            let rooms: HashMap<OwnedRoomId, RoomNames> = stream::iter(by_room)
                .map(|(room_id, senders)| {
                    let room = client.get_room(&room_id);
                    async move {
                        let room = room?;
                        let room_name = crate::room_state::room_name(&room).await;
                        let senders = member_profiles(&room, &senders).await.unwrap_or_default();
                        Some((room_id, RoomNames { room_name, senders }))
                    }
                })
                .buffer_unordered(CONCURRENT_LOOKUPS)
                .filter_map(std::future::ready)
                .collect()
                .await;
            let notifications = events
                .iter()
                .filter_map(|(room, notification, (event, trust))| {
                    let names = rooms.get(room.room_id())?;
                    let shown = convert(room, names, notification, event)?;
                    Some(InboxNotification {
                        trust: *trust,
                        ..shown
                    })
                })
                .collect();
            Ok(NotificationFeed {
                notifications,
                next_token: response.next_token.filter(|token| !token.is_empty()),
            })
        })
    }
}

/// A room's name and the profiles of its notifications' senders.
struct RoomNames {
    room_name: String,
    senders: HashMap<OwnedUserId, MemberProfile>,
}

/// Each room of `events` once, in order, with the valid senders of its events,
/// each once.
fn senders_by_room<'a>(
    events: impl IntoIterator<Item = (&'a RoomId, &'a Value)>,
) -> Vec<(OwnedRoomId, Vec<OwnedUserId>)> {
    let mut rooms: Vec<(OwnedRoomId, Vec<OwnedUserId>)> = Vec::new();
    for (room_id, event) in events {
        let index = match rooms.iter().position(|(id, _)| id == room_id) {
            Some(index) => index,
            None => {
                rooms.push((room_id.to_owned(), Vec::new()));
                rooms.len() - 1
            }
        };
        if let Some(sender) = event_sender(event)
            && !rooms[index].1.contains(&sender)
        {
            rooms[index].1.push(sender);
        }
    }
    rooms
}

fn event_sender(event: &Value) -> Option<OwnedUserId> {
    UserId::parse(event.get("sender").and_then(Value::as_str)?).ok()
}

/// The notification's event as JSON, decrypted where it is encrypted and the
/// keys are there, and its warning.
async fn loaded(
    room: &Room,
    notification: &get_notifications::v3::Notification,
) -> Option<(Value, Option<TrustWarning>)> {
    let json: Value = notification.event.deserialize_as_unchecked().ok()?;
    let decrypted = if event_type(&json) == "m.room.encrypted" {
        decrypt(room, &notification.event).await
    } else {
        None
    };
    let (json, event) = decrypted.unwrap_or_else(|| {
        let event = notification.event.clone();
        (json, TimelineEvent::from_plaintext(event))
    });
    Some((json, trust::of_event(room, &event).await))
}

fn convert(
    room: &Room,
    names: &RoomNames,
    notification: &get_notifications::v3::Notification,
    event: &Value,
) -> Option<InboxNotification> {
    let sender_name = event_sender(event)
        .and_then(|sender| names.senders.get(&sender))
        .and_then(|profile| profile.name.clone());
    build_notification(NotificationParts {
        room_id: notification.room_id.to_string(),
        room_name: names.room_name.clone(),
        event,
        sender_name,
        own_user_id: Some(room.own_user_id().to_string()),
        is_read: notification.read,
        is_highlight: notification.actions.iter().any(Action::is_highlight),
    })
}

/// The decrypted event, as JSON too, or `None` without the keys.
async fn decrypt(room: &Room, raw: &Raw<impl Sized>) -> Option<(Value, TimelineEvent)> {
    let decrypted = room
        .decrypt_event(raw.cast_ref_unchecked(), None)
        .await
        .ok()?;
    let decrypted = crate::encryption_service::with_backed_up_key(room, decrypted).await;
    if decrypted.kind.is_utd() {
        return None;
    }
    let json = decrypted.raw().deserialize_as_unchecked().ok()?;
    Some((json, decrypted))
}

struct NotificationParts<'a> {
    room_id: String,
    room_name: String,
    event: &'a Value,
    sender_name: Option<String>,
    /// The user's own id: an event about them says "you".
    own_user_id: Option<String>,
    is_read: bool,
    is_highlight: bool,
}

/// `None` for an event without id or sender (a malformed server response).
fn build_notification(parts: NotificationParts<'_>) -> Option<InboxNotification> {
    let event = parts.event;
    let event_id = event.get("event_id").and_then(Value::as_str)?.to_owned();
    let sender_id = event.get("sender").and_then(Value::as_str)?.to_owned();
    let sender_name = parts
        .sender_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| localpart(&sender_id).to_owned());
    let timestamp_ms = event
        .get("origin_server_ts")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(InboxNotification {
        room_id: parts.room_id,
        room_name: parts.room_name,
        event_id,
        sender_id,
        sender_name,
        timestamp_ms,
        body: event_text(event, parts.own_user_id.as_deref()),
        is_read: parts.is_read,
        is_highlight: parts.is_highlight,
        trust: None,
    })
}

fn event_type(event: &Value) -> &str {
    event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// `@alice:example.org` → `alice`.
pub fn localpart(user_id: &str) -> &str {
    let rest = user_id.strip_prefix('@').unwrap_or(user_id);
    rest.split_once(':').map_or(rest, |(local, _)| local)
}

const POLL_START_TYPES: [&str; 2] = ["m.poll.start", "org.matrix.msc3381.poll.start"];

/// What a line of the inbox, the Saved page or a pin says, without the words:
/// [`PreviewText::to_plain`] words it in the language on screen, so a change of
/// language reaches what is already loaded. Events are said without their
/// sender, whose name is shown right above ("bob" / "Joined the room").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewText {
    /// The message's own words.
    Written(String),
    /// A message without any text.
    Message,
    Deleted,
    Encrypted,
    Sticker,
    /// With the question, if it can be read.
    Poll(Option<String>),
    /// With the file name, if there is one.
    Photo(Option<String>),
    Video,
    Voice,
    Audio,
    File(Option<String>),
    Location,
    Joined,
    Left,
    Invited(Who),
    RejectedInvitation,
    RevokedInvitation(Who),
    Unbanned(Who),
    WithdrewRequest,
    TurnedDownRequest(Who),
    Kicked(Who),
    Banned(Who),
    AskedToJoin,
    /// A request to verify each other, which the direct chat holds as a
    /// message.
    VerificationRequest,
    ChangedMembership,
    UpdatedProfile,
    ChangedDisplayName(String),
    RemovedDisplayName,
    ChangedAvatar,
    RemovedAvatar,
    Room(RoomChange),
    RemovedRoomName,
    RemovedRoomTopic,
    RemovedRoomAvatar,
    StartedCall,
    /// An event this app has no words for; never its raw type.
    Unknown,
}

/// Whom a membership change is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    You,
    Named(String),
}

impl PreviewText {
    pub fn to_plain(&self) -> String {
        use Who::{Named, You};
        let text = match self {
            Self::Written(text) => return text.clone(),
            Self::Message => t!("Message"),
            Self::Deleted => t!("This message has been deleted"),
            Self::Encrypted => t!("Encrypted message"),
            Self::Sticker => t!("Sticker"),
            Self::Poll(Some(question)) => return format!("📊 {question}"),
            Self::Poll(None) => t!("📊 Poll"),
            Self::Photo(Some(name)) => return t!("Photo: {{name}}", name = name),
            Self::Photo(None) => t!("Photo"),
            Self::Video => t!("Video"),
            Self::Voice => t!("Voice message"),
            Self::Audio => t!("Audio"),
            Self::File(Some(name)) => return t!("File: {{name}}", name = name),
            Self::File(None) => t!("File"),
            Self::Location => t!("Location"),
            Self::Joined => t!("Joined the room"),
            Self::Left => t!("Left the room"),
            Self::Invited(You) => t!("Invited you"),
            Self::Invited(Named(name)) => return t!("Invited {{name}}", name = name),
            Self::RejectedInvitation => t!("Rejected the invitation"),
            Self::RevokedInvitation(You) => t!("Revoked your invitation"),
            Self::RevokedInvitation(Named(name)) => {
                return t!("Revoked {{name}}'s invitation", name = name);
            }
            Self::Unbanned(You) => t!("Unbanned you"),
            Self::Unbanned(Named(name)) => return t!("Unbanned {{name}}", name = name),
            Self::WithdrewRequest => t!("Withdrew the request to join"),
            Self::TurnedDownRequest(You) => t!("Turned down your request to join"),
            Self::TurnedDownRequest(Named(name)) => {
                return t!("Turned down {{name}}'s request to join", name = name);
            }
            Self::Kicked(You) => t!("Kicked you"),
            Self::Kicked(Named(name)) => return t!("Kicked {{name}}", name = name),
            Self::Banned(You) => t!("Banned you"),
            Self::Banned(Named(name)) => return t!("Banned {{name}}", name = name),
            Self::AskedToJoin => t!("Asked to join the room"),
            Self::VerificationRequest => t!("Asked to verify each other"),
            Self::ChangedMembership => t!("Changed a membership"),
            Self::UpdatedProfile => t!("Updated their profile"),
            Self::ChangedDisplayName(name) => {
                return t!("Changed their display name to {{name}}", name = name);
            }
            Self::RemovedDisplayName => t!("Removed their display name"),
            Self::ChangedAvatar => t!("Changed their avatar"),
            Self::RemovedAvatar => t!("Removed their avatar"),
            Self::Room(change) => room_change_line(*change),
            Self::RemovedRoomName => t!("Removed the room name"),
            Self::RemovedRoomTopic => t!("Removed the room topic"),
            Self::RemovedRoomAvatar => t!("Removed the room avatar"),
            Self::StartedCall => t!("Started a call"),
            Self::Unknown => t!("Sent something this app cannot show"),
        };
        text.to_owned()
    }
}

/// [`RoomChange`] without the sender.
fn room_change_line(change: RoomChange) -> &'static str {
    use RoomChange as C;
    match change {
        C::Name => t!("Changed the room name"),
        C::Topic => t!("Changed the room topic"),
        C::Avatar => t!("Changed the room avatar"),
        C::Created => t!("Created the room"),
        C::Encrypted => t!("Turned on end-to-end encryption"),
        C::Address => t!("Changed the room address"),
        C::HistoryVisibility => t!("Changed who can read the history"),
        C::JoinRules => t!("Changed who can join the room"),
        C::GuestAccess => t!("Changed guest access"),
        C::Permissions => t!("Changed the permissions"),
        C::PinnedMessages => t!("Changed the pinned messages"),
        C::Upgraded => t!("Upgraded the room"),
        C::SpaceStructure | C::Settings => t!("Changed the room settings"),
    }
}

pub(crate) fn event_text(event: &Value, own_user_id: Option<&str>) -> PreviewText {
    use PreviewText as P;
    let kind = event_type(event);
    let redacted = event
        .get("unsigned")
        .and_then(|unsigned| unsigned.get("redacted_because"))
        .is_some();
    if redacted {
        return P::Deleted;
    }
    let content = event.get("content");
    if kind == "m.room.encrypted" {
        return P::Encrypted;
    }
    if kind == "m.sticker" {
        return P::Sticker;
    }
    if POLL_START_TYPES.contains(&kind) {
        return P::Poll(content.and_then(poll_question));
    }
    if kind != "m.room.message" {
        return state_event_text(event, own_user_id);
    }
    let Some(content) = content else {
        return P::Message;
    };
    let text = |key: &str| content.get(key).and_then(Value::as_str).unwrap_or_default();
    let body = text("body");
    let filename = text("filename");
    let name = if filename.is_empty() { body } else { filename };
    // Shown without the characters that would disguise its extension.
    let name = crate::visible_text::clean_name(Some(name));
    match text("msgtype") {
        "m.image" => P::Photo(name),
        "m.video" => P::Video,
        "m.audio" if content.get("org.matrix.msc3245.voice").is_some() => P::Voice,
        "m.audio" => P::Audio,
        // A HEIC sent as a file is shown as a photo ([`crate::heif`]).
        "m.file"
            if crate::heif::file_is_photo(
                content["info"]["mimetype"].as_str(),
                name.as_deref().unwrap_or_default(),
                content["info"]["size"].as_u64(),
            ) =>
        {
            P::Photo(name)
        }
        "m.file" => P::File(name),
        "m.location" => P::Location,
        // The body is for apps that cannot verify.
        "m.key.verification.request" => P::VerificationRequest,
        _ => {
            let field = |key: &str| content.get(key).and_then(Value::as_str);
            let text = raw_quote_text(body, field("format"), field("formatted_body"));
            let text = unwrap_matrix_to_links(&text);
            let text = text.trim();
            if text.is_empty() {
                P::Message
            } else {
                P::Written(text.to_owned())
            }
        }
    }
}

/// What a state event (or a call invite) did.
fn state_event_text(event: &Value, own_user_id: Option<&str>) -> PreviewText {
    use PreviewText as P;
    use RoomChange as C;
    let content = event.get("content");
    let has = |key: &str| {
        content
            .and_then(|content| content.get(key))
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let change = match event_type(event) {
        "m.room.member" => return member_text(event, own_user_id),
        "m.room.name" if has("name") => C::Name,
        "m.room.name" => return P::RemovedRoomName,
        "m.room.topic" if has("topic") => C::Topic,
        "m.room.topic" => return P::RemovedRoomTopic,
        "m.room.avatar" if has("url") => C::Avatar,
        "m.room.avatar" => return P::RemovedRoomAvatar,
        "m.room.create" => C::Created,
        "m.room.encryption" => C::Encrypted,
        "m.room.canonical_alias" => C::Address,
        "m.room.history_visibility" => C::HistoryVisibility,
        "m.room.join_rules" => C::JoinRules,
        "m.room.guest_access" => C::GuestAccess,
        "m.room.power_levels" => C::Permissions,
        "m.room.pinned_events" => C::PinnedMessages,
        "m.room.tombstone" => C::Upgraded,
        "m.call.invite" | "m.rtc.notification" | "org.matrix.msc4075.rtc.notification" => {
            return P::StartedCall;
        }
        _ if event.get("state_key").is_some() => C::Settings,
        _ => return P::Unknown,
    };
    P::Room(change)
}

/// An `m.room.member` event, from what it changed: the previous membership
/// comes from `unsigned.prev_content`, as the server sends it.
fn member_text(event: &Value, own_user_id: Option<&str>) -> PreviewText {
    use PreviewText as P;
    let content = event.get("content");
    let previous = event
        .get("unsigned")
        .and_then(|unsigned| unsigned.get("prev_content"));
    let membership = field(content, "membership").unwrap_or_default();
    let before = field(previous, "membership").unwrap_or("leave");
    let sender = event.get("sender").and_then(Value::as_str);
    let target_id = event
        .get("state_key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let is_you = !target_id.is_empty() && own_user_id == Some(target_id);
    let target = if is_you {
        Who::You
    } else {
        Who::Named(
            field(content, "displayname")
                .or(field(previous, "displayname"))
                .unwrap_or_else(|| localpart(target_id))
                .to_owned(),
        )
    };
    let by_self = sender == Some(target_id);
    match (membership, before) {
        ("join", "join") => {
            let (name, old_name) = (
                field(content, "displayname"),
                field(previous, "displayname"),
            );
            let (avatar, old_avatar) =
                (field(content, "avatar_url"), field(previous, "avatar_url"));
            match name {
                _ if name == old_name && avatar == old_avatar => P::UpdatedProfile,
                Some(name) if name != old_name.unwrap_or_default() => {
                    P::ChangedDisplayName(name.to_owned())
                }
                None if old_name.is_some() => P::RemovedDisplayName,
                _ if avatar.is_some() => P::ChangedAvatar,
                _ => P::RemovedAvatar,
            }
        }
        ("join", _) => P::Joined,
        ("invite", _) => P::Invited(target),
        ("leave", "invite") if by_self => P::RejectedInvitation,
        ("leave", "invite") => P::RevokedInvitation(target),
        ("leave", "ban") => P::Unbanned(target),
        ("leave", "knock") if by_self => P::WithdrewRequest,
        ("leave", "knock") => P::TurnedDownRequest(target),
        ("leave", _) if by_self => P::Left,
        ("leave", _) => P::Kicked(target),
        ("ban", _) => P::Banned(target),
        ("knock", _) => P::AskedToJoin,
        _ => P::ChangedMembership,
    }
}

/// A non-blank text field of a member event's content, trimmed.
fn field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The question of a poll start event, in either content shape (MSC3381 as
/// Element sends it, or the stable `m.poll`).
fn poll_question(content: &Value) -> Option<String> {
    let block = ["m.poll", "m.poll.start", "org.matrix.msc3381.poll.start"]
        .iter()
        .find_map(|key| content.get(*key).filter(|block| block.is_object()))?;
    let question = block.get("question")?;
    let text = match question {
        Value::String(text) => Some(text.as_str()),
        Value::Object(_) => question
            .get("m.text")
            .and_then(Value::as_array)
            .and_then(|texts| {
                let plain = texts.iter().find(|text| {
                    text.get("mimetype")
                        .is_none_or(|mime| mime.as_str() == Some("text/plain"))
                });
                plain.or(texts.first())?.get("body")?.as_str()
            })
            .or_else(|| question.get("m.text").and_then(Value::as_str))
            .or_else(|| {
                question
                    .get("org.matrix.msc1767.text")
                    .and_then(Value::as_str)
            })
            .or_else(|| question.get("body").and_then(Value::as_str)),
        _ => None,
    }?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn unwrap_matrix_to_links(text: &str) -> String {
    const TARGET: &str = "](https://matrix.to/#/";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        let link = after_open.find(TARGET).and_then(|label_end| {
            let label = &after_open[..label_end];
            let valid_label = !label.is_empty()
                && label.chars().count() <= 256
                && !label.contains(['[', ']', '\n']);
            let target = &after_open[label_end + TARGET.len()..];
            let close = target.find(')')?;
            let valid_target = close > 0
                && target[..close].chars().count() <= 512
                && !target[..close].contains(char::is_whitespace);
            (valid_label && valid_target).then(|| (label, label_end + TARGET.len() + close + 1))
        });
        match link {
            Some((label, consumed)) => {
                out.push_str(&rest[..open]);
                out.push_str(label);
                rest = &after_open[consumed..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after_open;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(content: Value) -> Value {
        json!({
            "type": "m.room.message",
            "event_id": "$event",
            "sender": "@alice:example.org",
            "origin_server_ts": 1_700_000_000_000_u64,
            "content": content,
        })
    }

    fn event_text_plain(event: &Value) -> String {
        event_text(event, None).to_plain()
    }

    #[test]
    fn a_verification_request_says_so_and_not_its_fallback() {
        let event = message(json!({
            "msgtype": "m.key.verification.request",
            "body": "Alice is requesting to verify your key, but your client does not support it.",
        }));
        assert_eq!(event_text_plain(&event), "Asked to verify each other");
    }

    fn parts(event: &Value) -> NotificationParts<'_> {
        NotificationParts {
            room_id: "!room:example.org".into(),
            room_name: "General".into(),
            event,
            sender_name: Some("Alice".into()),
            own_user_id: Some("@bob:example.org".into()),
            is_read: false,
            is_highlight: true,
        }
    }

    #[test]
    fn a_quoted_file_name_cannot_disguise_its_extension() {
        for msgtype in ["m.file", "m.image"] {
            let event = message(json!({ "msgtype": msgtype, "body": "invoice\u{202E}fdp.exe" }));
            let name = Some("invoicefdp.exe".to_owned());
            assert!(
                matches!(
                    event_text(&event, None),
                    PreviewText::File(ref shown) | PreviewText::Photo(ref shown) if *shown == name
                ),
                "{msgtype}"
            );
        }
    }

    #[test]
    fn senders_are_grouped_by_room_once_each() {
        let room_a = RoomId::parse("!a:example.org").unwrap();
        let room_b = RoomId::parse("!b:example.org").unwrap();
        let from = |sender: &str| json!({ "sender": sender });
        let events = [
            (&*room_a, from("@alice:example.org")),
            (&*room_b, from("@bob:example.org")),
            (&*room_a, from("@carol:example.org")),
            (&*room_a, from("@alice:example.org")),
            (&*room_b, from("not a user")),
            (&*room_b, json!({})),
        ];
        let groups: Vec<(String, Vec<String>)> =
            senders_by_room(events.iter().map(|(room, event)| (*room, event)))
                .into_iter()
                .map(|(room, senders)| {
                    let senders = senders.iter().map(ToString::to_string).collect();
                    (room.to_string(), senders)
                })
                .collect();
        assert_eq!(
            groups,
            vec![
                (
                    "!a:example.org".to_owned(),
                    vec![
                        "@alice:example.org".to_owned(),
                        "@carol:example.org".to_owned()
                    ]
                ),
                (
                    "!b:example.org".to_owned(),
                    vec!["@bob:example.org".to_owned()]
                ),
            ]
        );
    }

    #[test]
    fn converts_a_text_notification() {
        let event = message(json!({ "msgtype": "m.text", "body": "hi @bob" }));
        let item = build_notification(parts(&event)).expect("valid event");
        assert_eq!(
            item,
            InboxNotification {
                room_id: "!room:example.org".into(),
                room_name: "General".into(),
                event_id: "$event".into(),
                sender_id: "@alice:example.org".into(),
                sender_name: "Alice".into(),
                timestamp_ms: 1_700_000_000_000,
                body: PreviewText::Written("hi @bob".into()),
                is_read: false,
                is_highlight: true,
                trust: None,
            }
        );
    }

    #[test]
    fn sender_without_display_name_shows_the_localpart() {
        let event = message(json!({ "msgtype": "m.text", "body": "x" }));
        for name in [None, Some("  ".to_owned())] {
            let item = build_notification(NotificationParts {
                sender_name: name,
                ..parts(&event)
            })
            .expect("valid event");
            assert_eq!(item.sender_name, "alice");
        }
        assert_eq!(localpart("@bob:example.org"), "bob");
        assert_eq!(localpart("odd"), "odd");
        assert_eq!(localpart(""), "");
    }

    #[test]
    fn events_without_id_or_sender_are_skipped() {
        let mut event = message(json!({ "body": "x" }));
        event.as_object_mut().expect("object").remove("event_id");
        assert!(build_notification(parts(&event)).is_none());
        let mut event = message(json!({ "body": "x" }));
        event.as_object_mut().expect("object").remove("sender");
        assert!(build_notification(parts(&event)).is_none());
    }

    #[test]
    fn text_drops_the_reply_fallback_and_matrix_to_links() {
        let event = message(json!({
            "msgtype": "m.text",
            "body": "> <@bob:example.org> question\n\nthanks [Bob](https://matrix.to/#/@bob:example.org)!",
        }));
        assert_eq!(event_text_plain(&event), "thanks Bob!");
        let empty = message(json!({ "msgtype": "m.text", "body": "  " }));
        assert_eq!(event_text_plain(&empty), "Message");
    }

    #[test]
    fn media_and_other_events_get_labels() {
        let cases = [
            (
                json!({ "msgtype": "m.image", "body": "cat.png" }),
                "Photo: cat.png",
            ),
            (
                json!({ "msgtype": "m.image", "body": "caption", "filename": "cat.png" }),
                "Photo: cat.png",
            ),
            (json!({ "msgtype": "m.image", "body": "" }), "Photo"),
            (json!({ "msgtype": "m.video", "body": "v.mp4" }), "Video"),
            (json!({ "msgtype": "m.audio", "body": "a.ogg" }), "Audio"),
            (
                json!({ "msgtype": "m.audio", "body": "a.ogg", "org.matrix.msc3245.voice": {} }),
                "Voice message",
            ),
            (
                json!({ "msgtype": "m.file", "body": "doc.pdf" }),
                "File: doc.pdf",
            ),
            (
                json!({ "msgtype": "m.file", "body": "IMG_1.HEIC" }),
                "Photo: IMG_1.HEIC",
            ),
            (
                json!({ "msgtype": "m.file", "body": "shot", "info": { "mimetype": "image/heif" } }),
                "Photo: shot",
            ),
            (
                json!({ "msgtype": "m.location", "body": "geo" }),
                "Location",
            ),
        ];
        for (content, label) in cases {
            assert_eq!(event_text_plain(&message(content)), label);
        }
        assert_eq!(
            event_text_plain(&json!({ "type": "m.room.encrypted", "content": {} })),
            "Encrypted message"
        );
        assert_eq!(
            event_text_plain(&json!({ "type": "m.sticker", "content": { "body": "s" } })),
            "Sticker"
        );
        let mut redacted = message(json!({}));
        redacted["unsigned"] = json!({ "redacted_because": {} });
        assert_eq!(event_text_plain(&redacted), "This message has been deleted");
    }

    fn member(sender: &str, target: &str, content: Value, previous: Option<Value>) -> Value {
        let mut event = json!({
            "type": "m.room.member",
            "sender": sender,
            "state_key": target,
            "content": content,
        });
        if let Some(previous) = previous {
            event["unsigned"] = json!({ "prev_content": previous });
        }
        event
    }

    #[test]
    fn membership_changes_are_worded() {
        let me = Some("@me:x");
        let text = |event: &Value| event_text(event, me).to_plain();
        let join = json!({ "membership": "join" });
        let invite = json!({ "membership": "invite" });
        let leave = json!({ "membership": "leave" });
        let cases = [
            (
                member("@bob:x", "@bob:x", join.clone(), None),
                "Joined the room",
            ),
            (
                member("@bob:x", "@bob:x", join.clone(), Some(invite.clone())),
                "Joined the room",
            ),
            (
                member("@bob:x", "@me:x", invite.clone(), None),
                "Invited you",
            ),
            (
                member(
                    "@bob:x",
                    "@ann:x",
                    json!({ "membership": "invite", "displayname": "Ann" }),
                    None,
                ),
                "Invited Ann",
            ),
            (
                member("@bob:x", "@ann:x", invite.clone(), None),
                "Invited ann",
            ),
            (
                member("@bob:x", "@bob:x", leave.clone(), Some(join.clone())),
                "Left the room",
            ),
            (
                member("@bob:x", "@bob:x", leave.clone(), Some(invite.clone())),
                "Rejected the invitation",
            ),
            (
                member("@bob:x", "@me:x", leave.clone(), Some(invite.clone())),
                "Revoked your invitation",
            ),
            (
                member("@bob:x", "@ann:x", leave.clone(), Some(invite)),
                "Revoked ann's invitation",
            ),
            (
                member("@bob:x", "@me:x", leave.clone(), Some(join)),
                "Kicked you",
            ),
            (
                member(
                    "@bob:x",
                    "@ann:x",
                    leave.clone(),
                    Some(json!({ "membership": "ban" })),
                ),
                "Unbanned ann",
            ),
            (
                member("@bob:x", "@ann:x", json!({ "membership": "ban" }), None),
                "Banned ann",
            ),
            (
                member("@bob:x", "@bob:x", json!({ "membership": "knock" }), None),
                "Asked to join the room",
            ),
            (
                member(
                    "@bob:x",
                    "@bob:x",
                    leave.clone(),
                    Some(json!({ "membership": "knock" })),
                ),
                "Withdrew the request to join",
            ),
            (
                member(
                    "@bob:x",
                    "@ann:x",
                    leave,
                    Some(json!({ "membership": "knock" })),
                ),
                "Turned down ann's request to join",
            ),
            (
                member("@bob:x", "@bob:x", json!({}), None),
                "Changed a membership",
            ),
        ];
        for (event, expected) in cases {
            assert_eq!(text(&event), expected, "{event}");
        }
    }

    #[test]
    fn profile_changes_are_worded() {
        let profile = |name: Option<&str>, avatar: Option<&str>| json!({ "membership": "join", "displayname": name, "avatar_url": avatar });
        let change = |before: Value, after: Value| {
            event_text_plain(&member("@bob:x", "@bob:x", after, Some(before)))
        };
        assert_eq!(
            change(profile(Some("bob"), None), profile(Some("Bob"), None)),
            "Changed their display name to Bob"
        );
        assert_eq!(
            change(profile(Some("bob"), None), profile(None, None)),
            "Removed their display name"
        );
        assert_eq!(
            change(profile(None, None), profile(None, Some("mxc://x/a"))),
            "Changed their avatar"
        );
        assert_eq!(
            change(profile(None, Some("mxc://x/a")), profile(None, None)),
            "Removed their avatar"
        );
        assert_eq!(
            change(profile(Some("b"), None), profile(Some("b"), None)),
            "Updated their profile"
        );
    }

    #[test]
    fn other_state_events_never_show_their_type() {
        let state = |kind: &str, content: Value| {
            event_text_plain(&json!({ "type": kind, "state_key": "", "content": content }))
        };
        assert_eq!(
            state("m.room.name", json!({ "name": "Rust" })),
            "Changed the room name"
        );
        assert_eq!(
            state("m.room.name", json!({ "name": "" })),
            "Removed the room name"
        );
        assert_eq!(
            state("m.room.topic", json!({ "topic": "t" })),
            "Changed the room topic"
        );
        assert_eq!(state("m.room.avatar", json!({})), "Removed the room avatar");
        assert_eq!(
            state("m.room.encryption", json!({})),
            "Turned on end-to-end encryption"
        );
        assert_eq!(
            state("org.example.custom", json!({})),
            "Changed the room settings"
        );
        assert_eq!(
            event_text_plain(&json!({ "type": "m.call.invite", "content": {} })),
            "Started a call"
        );
        assert_eq!(
            event_text_plain(&json!({ "type": "org.example.thing", "content": {} })),
            "Sent something this app cannot show"
        );
    }

    #[test]
    fn notification_about_the_user_says_you() {
        let event = json!({
            "type": "m.room.member",
            "event_id": "$event",
            "sender": "@alice:example.org",
            "state_key": "@bob:example.org",
            "content": { "membership": "invite", "displayname": "Bob" },
        });
        let item = build_notification(parts(&event)).expect("valid event");
        assert_eq!(item.body, PreviewText::Invited(Who::You));
    }

    #[test]
    fn polls_show_their_question() {
        let element = json!({
            "type": "org.matrix.msc3381.poll.start",
            "content": { "org.matrix.msc3381.poll.start": {
                "question": { "org.matrix.msc1767.text": "Pizza?" }, "answers": []
            } },
        });
        assert_eq!(event_text_plain(&element), "📊 Pizza?");
        let stable = json!({
            "type": "m.poll.start",
            "content": { "m.poll": {
                "question": { "m.text": [{ "mimetype": "text/html", "body": "<b>x</b>" }, { "body": "Tea?" }] },
            } },
        });
        assert_eq!(event_text_plain(&stable), "📊 Tea?");
        let broken = json!({ "type": "m.poll.start", "content": {} });
        assert_eq!(event_text_plain(&broken), "📊 Poll");
    }

    #[test]
    fn only_matrix_to_links_are_unwrapped() {
        assert_eq!(
            unwrap_matrix_to_links("[a](https://example.org) [b](https://matrix.to/#/@b:x)"),
            "[a](https://example.org) b"
        );
        assert_eq!(
            unwrap_matrix_to_links("[[x](https://matrix.to/#/@x:y)"),
            "[x"
        );
        assert_eq!(
            unwrap_matrix_to_links("[a](https://matrix.to/#/has space)"),
            "[a](https://matrix.to/#/has space)"
        );
        assert_eq!(unwrap_matrix_to_links("no links ["), "no links [");
    }
}
