//! The public room directory of a homeserver, which Explore lists page by
//! page.

use anyhow::{Context, anyhow};
use diddy_i18n::t;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::client::directory::get_public_rooms_filtered;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::directory::{PublicRoomsChunk, RoomTypeFilter};
use matrix_sdk::ruma::room::{JoinRuleKind, JoinRuleSummary, RoomType};
use matrix_sdk::ruma::{OwnedServerName, RoomAliasId, RoomOrAliasId, ServerName, UInt};
use tracing::warn;

use crate::room_address::{RoomAddress, route_to};
use crate::service::{Core, CoreFuture};

/// Rooms asked for at a time when the query does not say.
const PAGE_SIZE: u32 = 30;
/// The most rooms one page may ask for.
const MAX_PAGE_SIZE: u32 = 500;

/// Which kind of rooms a directory query lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DirectoryRoomType {
    #[default]
    All,
    Spaces,
    /// Rooms that are not spaces.
    Rooms,
}

impl DirectoryRoomType {
    fn filter(self) -> Vec<RoomTypeFilter> {
        match self {
            Self::All => Vec::new(),
            Self::Spaces => vec![RoomTypeFilter::Space],
            Self::Rooms => vec![RoomTypeFilter::Default],
        }
    }
}

/// One page of the directory to ask for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectoryQuery {
    /// Another server's directory, as typed; empty for the user's own.
    pub server: String,
    /// Searched for by the server; empty lists everything.
    pub term: String,
    /// [`DirectoryPage::next`] or [`DirectoryPage::prev`] of the page
    /// shown; `None` for the first one.
    pub since: Option<String>,
    pub room_type: DirectoryRoomType,
    /// Rooms per page; 0 for the default.
    pub limit: u32,
}

/// A room or space listed in a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicRoom {
    pub room_id: String,
    pub name: Option<String>,
    /// The main address, `#name:server`.
    pub alias: Option<String>,
    /// On one line; empty without one.
    pub topic: String,
    pub avatar_url: Option<String>,
    pub member_count: u64,
    pub is_space: bool,
    /// Listed, but joining takes an invite.
    pub invite_only: bool,
    /// What [`Core::join_room_at`] takes to join it.
    pub address: RoomAddress,
}

impl PublicRoom {
    /// The name, or whatever else identifies the room.
    pub fn title(&self) -> &str {
        self.name
            .as_deref()
            .or(self.alias.as_deref())
            .unwrap_or_else(|| t!("Unnamed room"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectoryPage {
    pub rooms: Vec<PublicRoom>,
    /// Where the next page starts; `None` on the last one.
    pub next: Option<String>,
    /// Where the page before starts; `None` on the first one.
    pub prev: Option<String>,
}

/// The server whose directory to ask, from what the user typed: a server name
/// or its URL. `None` stands for the user's own server.
fn directory_server(input: &str, own_server: &str) -> Result<Option<OwnedServerName>, String> {
    let input = directory_name(input);
    if input.is_empty() || input.eq_ignore_ascii_case(own_server) {
        return Ok(None);
    }
    ServerName::parse(input)
        .map(Some)
        .map_err(|_| t!("That is not a server name, e.g. matrix.org.").to_owned())
}

fn directory_name(input: &str) -> &str {
    let input = input.trim();
    input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .unwrap_or(input)
        .trim_end_matches('/')
}

/// Validate before saving a server as well as before querying it.
pub fn parse_directory_server(input: &str) -> Result<OwnedServerName, &'static str> {
    ServerName::parse(directory_name(input))
        .map_err(|_| t!("That is not a server name, e.g. matrix.org."))
}

/// One line without the line breaks and runs of spaces topics often have.
pub(crate) fn one_line(text: Option<&str>) -> String {
    crate::visible_text::clean(text.unwrap_or_default())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn public_room(chunk: PublicRoomsChunk, server: Option<&ServerName>) -> PublicRoom {
    let alias = chunk.canonical_alias.map(|alias| alias.to_string());
    let via = server.map(ToOwned::to_owned);
    let address = route_to(&chunk.room_id, alias.as_deref(), via.as_slice());
    PublicRoom {
        room_id: chunk.room_id.to_string(),
        name: Some(one_line(chunk.name.as_deref())).filter(|name| !name.is_empty()),
        alias,
        topic: one_line(chunk.topic.as_deref()),
        avatar_url: chunk.avatar_url.map(|url| url.to_string()),
        member_count: u64::from(chunk.num_joined_members),
        is_space: chunk.room_type == Some(RoomType::Space),
        invite_only: matches!(
            chunk.join_rule,
            JoinRuleKind::Invite | JoinRuleKind::Knock | JoinRuleKind::Private
        ),
        address,
    }
}

/// `server` is the other server that was asked, if any; `status` is the
/// HTTP status of the answer, if there was one.
fn directory_error(
    kind: Option<&ErrorKind>,
    status: Option<u16>,
    server: Option<&str>,
    description: &str,
) -> String {
    let whose = server.unwrap_or_else(|| diddy_i18n::t!("your server"));
    match (kind, status, server) {
        (Some(ErrorKind::Forbidden), _, _) => diddy_i18n::t!(
            "{{server}} does not share its room directory.",
            server = whose
        ),
        (Some(ErrorKind::LimitExceeded(_)), _, _) => {
            diddy_i18n::t!("The server asks you to slow down. Try again in a moment.").to_owned()
        }
        // The user's server answers for the other one and could not reach
        // it, e.g. because what was typed is an address, not the server's
        // name.
        (_, Some(502 | 504), Some(server)) => diddy_i18n::t!(
            "Your server could not reach {{server}}. Check that this is the server's name, as in #room:{{server}}.",
            server = server
        ),
        _ => diddy_i18n::t!(
            "Could not load the room directory of {{server}}: {{reason}}",
            server = whose,
            reason = description
        ),
    }
}

impl Core {
    /// One page of a public room directory.
    pub fn public_rooms(&self, query: DirectoryQuery) -> CoreFuture<DirectoryPage> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client.user_id().context("not logged in")?.server_name();
            let server =
                directory_server(&query.server, own.as_str()).map_err(|err| anyhow!(err))?;
            let mut request = get_public_rooms_filtered::v3::Request::new();
            request.server = server.clone();
            request.limit = Some(UInt::from(page_size(query.limit)));
            request.since = query.since;
            let term = query.term.trim();
            request.filter.generic_search_term = (!term.is_empty()).then(|| term.to_owned());
            request.filter.room_types = query.room_type.filter();

            // A few tries at most: by default the client retries server
            // errors again and again, and Explore shows a spinner until this
            // answers (#430).
            let response = client
                .send(request)
                .with_request_config(RequestConfig::short_retry())
                .await
                .map_err(|err| {
                    warn!("loading the room directory failed: {err:#}");
                    let status = err
                        .as_client_api_error()
                        .map(|error| error.status_code.as_u16());
                    anyhow!(directory_error(
                        err.client_api_error_kind(),
                        status,
                        server.as_deref().map(ServerName::as_str),
                        &err.to_string(),
                    ))
                })?;
            Ok(DirectoryPage {
                rooms: response
                    .chunk
                    .into_iter()
                    .map(|chunk| public_room(chunk, server.as_deref()))
                    .collect(),
                next: response.next_batch,
                prev: response.prev_batch,
            })
        })
    }

    /// What a room's preview (MSC3266 summary, else its state or the
    /// directory) says about the room or space at `address`, an alias or
    /// room ID, as Explore's "Featured" cards show it.
    pub fn room_preview(&self, address: String) -> CoreFuture<PublicRoom> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let target = RoomOrAliasId::parse(address.trim()).map_err(|_| {
                anyhow!(t!("{{address}} is not a room address.", address = address))
            })?;
            let via: Vec<OwnedServerName> = target
                .server_name()
                .into_iter()
                .map(ToOwned::to_owned)
                .collect();
            let failed = || diddy_i18n::t!("Could not load {{address}}", address = address);
            // The SDK asks for the address first, and would ask for minutes.
            if let Ok(alias) = <&RoomAliasId>::try_from(&*target) {
                let known = crate::other_servers::room_alias(&client, alias).await;
                known.map_err(crate::tasks::error).with_context(failed)?;
            }
            let preview = client
                .get_room_preview(&target, via.clone())
                .await
                .map_err(crate::tasks::error)
                .with_context(failed)?;
            let alias = preview.canonical_alias.map(|alias| alias.to_string());
            let route_alias = alias
                .clone()
                .or_else(|| target.is_room_alias_id().then(|| target.to_string()));
            let room_id = preview.room_id;
            Ok(PublicRoom {
                room_id: room_id.to_string(),
                name: Some(one_line(preview.name.as_deref())).filter(|name| !name.is_empty()),
                alias,
                topic: one_line(preview.topic.as_deref()),
                avatar_url: preview.avatar_url.map(|url| url.to_string()),
                member_count: preview.num_joined_members,
                is_space: preview.room_type == Some(RoomType::Space),
                invite_only: preview.join_rule.as_ref().is_some_and(is_closed),
                address: route_to(&room_id, route_alias.as_deref(), &via),
            })
        })
    }
}

/// Joining takes an invite (or a knock).
fn is_closed(rule: &JoinRuleSummary) -> bool {
    matches!(
        rule,
        JoinRuleSummary::Invite | JoinRuleSummary::Knock | JoinRuleSummary::KnockRestricted(_)
    )
}

/// Rooms to ask for: the query's number, within what servers accept.
fn page_size(limit: u32) -> u32 {
    match limit {
        0 => PAGE_SIZE,
        limit => limit.min(MAX_PAGE_SIZE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(json: serde_json::Value) -> PublicRoomsChunk {
        let mut full = serde_json::json!({
            "room_id": "!abc:origin.org",
            "num_joined_members": 3,
            "world_readable": false,
            "guest_can_join": false,
        });
        full.as_object_mut()
            .unwrap()
            .extend(json.as_object().unwrap().clone());
        serde_json::from_value(full).unwrap()
    }

    #[test]
    fn server_input() {
        let server = |input| {
            directory_server(input, "example.org")
                .map(|server| server.map(|server| server.to_string()))
        };
        let other = Ok(Some("matrix.org".to_owned()));
        assert_eq!(server("matrix.org"), other);
        assert_eq!(server("  https://matrix.org/ "), other);
        assert_eq!(server("http://matrix.org"), other);
        assert_eq!(
            server("localhost:8008"),
            Ok(Some("localhost:8008".to_owned()))
        );
        // Our own directory is asked without naming a server.
        assert_eq!(server(""), Ok(None));
        assert_eq!(server("  "), Ok(None));
        assert_eq!(server("Example.org"), Ok(None));
        assert!(server("not a server").is_err());
        assert!(server("matrix.org/path").is_err());
        assert!(server("@alice:matrix.org").is_err());
    }

    #[test]
    fn rooms_are_converted() {
        let room = public_room(
            chunk(serde_json::json!({
                "name": " Rust ",
                "canonical_alias": "#rust:origin.org",
                "topic": "Crates,\n\ncargo   and more",
                "avatar_url": "mxc://origin.org/pic",
                "room_type": "m.space",
            })),
            None,
        );
        assert_eq!(room.title(), "Rust");
        assert_eq!(room.alias.as_deref(), Some("#rust:origin.org"));
        assert_eq!(room.topic, "Crates, cargo and more");
        assert_eq!(room.member_count, 3);
        assert!(room.is_space);
        assert!(!room.invite_only);
        assert_eq!(room.address.target, "#rust:origin.org");
    }

    #[test]
    fn a_bare_room_still_has_a_title_and_a_route() {
        let room = public_room(
            chunk(serde_json::json!({ "name": "  ", "join_rule": "knock" })),
            Some(<&ServerName>::try_from("other.net").unwrap()),
        );
        assert_eq!(room.title(), "Unnamed room");
        assert_eq!(room.topic, "");
        assert!(!room.is_space);
        assert!(room.invite_only);
        assert_eq!(room.address.target, "!abc:origin.org");
        // The server that listed it first, then the one in the ID.
        assert_eq!(room.address.via, ["other.net", "origin.org"]);
    }

    #[test]
    fn page_sizes_and_type_filters() {
        assert_eq!(page_size(0), PAGE_SIZE);
        assert_eq!(page_size(24), 24);
        assert_eq!(page_size(10_000), MAX_PAGE_SIZE);
        assert!(DirectoryRoomType::All.filter().is_empty());
        assert_eq!(DirectoryRoomType::Spaces.filter(), [RoomTypeFilter::Space]);
        assert_eq!(DirectoryRoomType::Rooms.filter(), [RoomTypeFilter::Default]);
        assert!(is_closed(&JoinRuleSummary::Invite));
        assert!(!is_closed(&JoinRuleSummary::Public));
    }

    #[test]
    fn errors_name_the_server() {
        assert_eq!(
            directory_error(
                Some(&ErrorKind::Forbidden),
                Some(403),
                Some("other.net"),
                "403"
            ),
            "other.net does not share its room directory."
        );
        assert_eq!(
            directory_error(None, None, None, "timed out"),
            "Could not load the room directory of your server: timed out"
        );
    }

    #[test]
    fn an_unreachable_server_gets_a_readable_error() {
        // A server that is reached by address but has another name: the
        // user's server fails to reach it (#430).
        assert_eq!(
            directory_error(
                None,
                Some(502),
                Some("127.0.0.1:8612"),
                "M_CONNECTION_FAILED"
            ),
            "Your server could not reach 127.0.0.1:8612. Check that this is the server's name, \
             as in #room:127.0.0.1:8612."
        );
        assert_eq!(
            directory_error(None, Some(504), Some("other.net"), "gateway timeout"),
            "Your server could not reach other.net. Check that this is the server's name, \
             as in #room:other.net."
        );
        // The user's own server failing keeps the general message.
        assert_eq!(
            directory_error(None, Some(502), None, "bad gateway"),
            "Could not load the room directory of your server: bad gateway"
        );
    }
}
