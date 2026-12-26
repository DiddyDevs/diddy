//! Room addresses: what the "join room" field accepts (an alias, a room ID
//! or a link to a room, including the `via` servers of a link), and the
//! published and local addresses a room's settings manage.

use anyhow::{Context, Result, anyhow, bail};
use diddy_i18n::t;
use matrix_sdk::ruma::api::client::{room::aliases, state::get_state_event_for_key};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::{OwnedRoomAliasId, OwnedServerName, RoomAliasId, RoomId, RoomOrAliasId};
use matrix_sdk::{Client, Room};
use serde_json::Value;

use crate::matrix_link::{MAX_VIA, MatrixLink, is_matrix_link, parse_matrix_link};
use crate::service::{Core, CoreFuture};

/// A room to join, as typed or pasted by the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomAddress {
    /// A room alias (`#name:server`) or room ID (`!opaque:server`).
    pub target: String,
    /// Servers that can help join the room, in order of preference.
    pub via: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressError {
    Empty,
    /// A user ID or a link to a user.
    IsUser,
    /// `#name` without the server part.
    MissingServer,
    /// A link that is none to Matrix.
    UnsupportedLink,
    Invalid,
}

impl AddressError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => diddy_i18n::t!("Enter a room address, like #room:example.org."),
            Self::IsUser => {
                diddy_i18n::t!(
                    "That is a person, not a room. Start a direct message with them instead."
                )
            }
            Self::MissingServer => {
                diddy_i18n::t!("Add the server to the address, like #room:example.org.")
            }
            Self::UnsupportedLink => {
                diddy_i18n::t!("Only matrix.to links can be used to join a room.")
            }
            Self::Invalid => {
                diddy_i18n::t!(
                    "That is not a room address. Use #room:example.org, a room ID or a matrix.to link."
                )
            }
        }
    }
}

impl std::fmt::Display for AddressError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for AddressError {}

/// Parses user input into a room to join.
pub fn parse_room_address(input: &str) -> Result<RoomAddress, AddressError> {
    // Links copied out of chats often come wrapped in angle brackets.
    let input = input
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    if input.is_empty() {
        return Err(AddressError::Empty);
    }
    if is_matrix_link(input) {
        return match parse_matrix_link(input) {
            Some(MatrixLink::Room(link)) if link.via.is_empty() => Ok(address_of(link.room)),
            Some(MatrixLink::Room(link)) => Ok(RoomAddress {
                target: link.room,
                via: link.via,
            }),
            Some(MatrixLink::User(_)) => Err(AddressError::IsUser),
            None => Err(AddressError::Invalid),
        };
    }
    if input.contains("://") {
        return Err(AddressError::UnsupportedLink);
    }
    match input.chars().next() {
        Some('@') => Err(AddressError::IsUser),
        Some('#') if !input.contains(':') => Err(AddressError::MissingServer),
        Some('#' | '!') if !input.contains(char::is_whitespace) => {
            let id = RoomOrAliasId::parse(input).map_err(|_| AddressError::Invalid)?;
            Ok(address_of(id.to_string()))
        }
        _ => Err(AddressError::Invalid),
    }
}

/// The address of a room of which only the ID or alias is known. An ID alone
/// does not say where the room is; its server is the best guess. Newer room
/// versions have IDs without one.
fn address_of(target: String) -> RoomAddress {
    let via = RoomId::parse(&target)
        .ok()
        .and_then(|id| Some(vec![id.server_name()?.to_string()]))
        .unwrap_or_default();
    RoomAddress { target, via }
}

/// How to join a room found in a directory or a space: by its address if it
/// has one, with `via` and then the server named in the ID to route through.
pub(crate) fn route_to(
    room_id: &RoomId,
    alias: Option<&str>,
    via: &[OwnedServerName],
) -> RoomAddress {
    let mut servers: Vec<String> = Vec::new();
    let own = room_id.server_name().map(|server| server.as_str());
    for server in via.iter().map(|server| server.as_str()).chain(own) {
        if servers.len() < MAX_VIA && !servers.iter().any(|known| known == server) {
            servers.push(server.to_owned());
        }
    }
    RoomAddress {
        target: alias.map_or_else(|| room_id.to_string(), str::to_owned),
        via: servers,
    }
}

/// The published addresses of a room, from its `m.room.canonical_alias`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishedAddresses {
    pub main: Option<String>,
    /// The other published addresses, without the main one.
    pub others: Vec<String>,
}

impl PublishedAddresses {
    /// Leaves out empty and repeated addresses, and the main one among the
    /// others.
    pub fn new(main: Option<String>, others: impl IntoIterator<Item = String>) -> Self {
        let main = main.filter(|alias| !alias.is_empty());
        let mut kept: Vec<String> = Vec::new();
        for alias in others {
            if !alias.is_empty() && main.as_ref() != Some(&alias) && !kept.contains(&alias) {
                kept.push(alias);
            }
        }
        Self { main, others: kept }
    }

    /// Reads the content of the state event.
    fn from_content(content: &Value) -> Self {
        let others = content["alt_aliases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned);
        Self::new(content["alias"].as_str().map(str::to_owned), others)
    }

    /// Every published address, the main one first.
    pub fn all(&self) -> Vec<&str> {
        self.main
            .iter()
            .chain(&self.others)
            .map(String::as_str)
            .collect()
    }

    pub fn contains(&self, alias: &str) -> bool {
        self.all().contains(&alias)
    }
}

/// A change to the published addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressChange {
    /// Makes an address the main one, publishing it if needed; `None` leaves
    /// the room without one. The old main address stays published.
    Main(Option<String>),
    Publish(Vec<String>),
    /// The main address stays: unset it first.
    Unpublish(Vec<String>),
}

impl AddressChange {
    pub fn apply(&self, current: &PublishedAddresses) -> PublishedAddresses {
        let others = current.others.iter().cloned();
        match self {
            Self::Main(main) => {
                let old = current.main.iter().cloned();
                PublishedAddresses::new(main.clone(), old.chain(others))
            }
            Self::Publish(aliases) => {
                PublishedAddresses::new(current.main.clone(), others.chain(aliases.clone()))
            }
            Self::Unpublish(aliases) => PublishedAddresses::new(
                current.main.clone(),
                others.filter(|alias| !aliases.contains(alias)),
            ),
        }
    }
}

/// The longest an address may be.
const MAX_ALIAS_BYTES: usize = 255;

/// The full address for what was typed as a new local address on `server`:
/// `#name:server`. Spaces become dashes.
pub fn local_address(input: &str, server: &str) -> Result<String, &'static str> {
    let input = input.trim();
    let input = input.strip_prefix('#').unwrap_or(input);
    // A whole address on our own server is fine too.
    let input = input
        .strip_suffix(server)
        .and_then(|rest| rest.strip_suffix(':'))
        .unwrap_or(input);
    let local = input.split_whitespace().collect::<Vec<_>>().join("-");
    if local.is_empty() {
        return Err(t!("Enter a name for the address."));
    }
    if local.contains(':') {
        return Err(t!("Enter only the part before the colon."));
    }
    let alias = format!("#{local}:{server}");
    // The specification's limit, which the parser does not check.
    if alias.len() > MAX_ALIAS_BYTES {
        return Err(t!("That address is too long."));
    }
    match RoomAliasId::parse(&alias) {
        Ok(_) => Ok(alias),
        Err(_) => Err(diddy_i18n::t!("That is not a valid address.")),
    }
}

fn parse_alias(alias: &str) -> Result<OwnedRoomAliasId> {
    RoomAliasId::parse(alias).map_err(|_| {
        anyhow!(diddy_i18n::t!(
            "{{alias}} is not a valid address.",
            alias = alias
        ))
    })
}

/// Writes a change to the published addresses. Starts from the server's
/// current ones, so a change that has not synced yet is kept.
pub(crate) async fn change_published(
    client: &Client,
    room: &Room,
    change: &AddressChange,
) -> Result<()> {
    let failed = t!("The change was not saved.");
    let request = get_state_event_for_key::v3::Request::new(
        room.room_id().to_owned(),
        StateEventType::RoomCanonicalAlias,
        String::new(),
    );
    let current = match client.send(request).await {
        Ok(response) => {
            let content = response.into_content();
            let content = serde_json::from_str(content.json().get()).context(failed)?;
            PublishedAddresses::from_content(&content)
        }
        // The room never had an address.
        Err(err) if err.client_api_error_kind() == Some(&ErrorKind::NotFound) => {
            PublishedAddresses::default()
        }
        Err(err) => return Err(crate::tasks::error(err)).context(failed),
    };
    let next = change.apply(&current);
    if next == current {
        return Ok(());
    }
    let main = next.main.as_deref().map(parse_alias).transpose()?;
    let others = next
        .others
        .iter()
        .map(|alias| parse_alias(alias))
        .collect::<Result<Vec<_>>>()?;
    room.privacy_settings()
        .update_canonical_alias(main, others)
        .await
        .map_err(crate::tasks::error)
        .context(failed)
}

impl Core {
    /// The addresses the homeserver has for the room, sorted. Whether they
    /// are published is up to the room's state.
    pub fn local_addresses(&self, room_id: String) -> CoreFuture<Vec<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let request = aliases::v3::Request::new(RoomId::parse(&room_id)?);
            let response = client
                .send(request)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not read the addresses."))?;
            let mut aliases: Vec<String> =
                response.aliases.iter().map(ToString::to_string).collect();
            aliases.sort();
            Ok(aliases)
        })
    }

    /// Adds `#<input>:<our server>` as an address of the room.
    pub fn add_local_address(&self, room_id: String, input: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room_id = RoomId::parse(&room_id)?;
            let server = client.user_id().context("not logged in")?.server_name();
            let alias = local_address(&input, server.as_str()).map_err(|err| anyhow!(err))?;
            let alias = parse_alias(&alias)?;
            if let Err(err) = client.create_room_alias(&alias, &room_id).await {
                // Servers answer a taken address with M_ROOM_IN_USE or only
                // with the status 409.
                let taken = err.client_api_error_kind() == Some(&ErrorKind::RoomInUse)
                    || err
                        .as_client_api_error()
                        .is_some_and(|err| err.status_code.as_u16() == 409);
                if taken {
                    bail!(diddy_i18n::t!("Address is already in use!"));
                }
                return Err(crate::tasks::error(err))
                    .context(diddy_i18n::t!("The server did not accept the address."));
            }
            Ok(())
        })
    }

    /// Removes addresses from the homeserver. Stops at the first it refuses.
    pub fn delete_local_addresses(&self, aliases: Vec<String>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            for alias in aliases {
                client
                    .remove_room_alias(&parse_alias(&alias)?)
                    .await
                    .map_err(crate::tasks::error)
                    .with_context(|| {
                        diddy_i18n::t!("Could not delete {{alias}}.", alias = alias)
                    })?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(target: &str, via: &[&str]) -> Result<RoomAddress, AddressError> {
        Ok(RoomAddress {
            target: target.into(),
            via: via.iter().map(|server| server.to_string()).collect(),
        })
    }

    #[test]
    fn aliases_and_ids() {
        assert_eq!(
            parse_room_address("  #rust:example.org "),
            parsed("#rust:example.org", &[])
        );
        assert_eq!(
            parse_room_address("!abc:example.org"),
            parsed("!abc:example.org", &["example.org"])
        );
        // Room version 12 IDs have no server part.
        assert_eq!(
            parse_room_address("!31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM"),
            parsed("!31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM", &[])
        );
        assert_eq!(
            parse_room_address("#room:localhost:8008"),
            parsed("#room:localhost:8008", &[])
        );
    }

    #[test]
    fn matrix_to_links() {
        assert_eq!(
            parse_room_address("https://matrix.to/#/#rust:example.org"),
            parsed("#rust:example.org", &[])
        );
        assert_eq!(
            parse_room_address("https://matrix.to/#/%23rust%3Aexample.org"),
            parsed("#rust:example.org", &[])
        );
        assert_eq!(
            parse_room_address(
                "https://matrix.to/#/!abc:example.org?via=example.org&via=matrix.org"
            ),
            parsed("!abc:example.org", &["example.org", "matrix.org"])
        );
        assert_eq!(
            parse_room_address("matrix.to/#/!abc%3Aexample.org/?via=a.org"),
            parsed("!abc:example.org", &["a.org"])
        );
        assert_eq!(
            parse_room_address("<http://matrix.to/#/#rust:example.org>"),
            parsed("#rust:example.org", &[])
        );
    }

    #[test]
    fn links_to_a_message_join_its_room() {
        for link in [
            "https://matrix.to/#/!abc:example.org/$event?via=a.org",
            "matrix:roomid/abc:example.org/e/event?via=a.org",
        ] {
            assert_eq!(
                parse_room_address(link),
                parsed("!abc:example.org", &["a.org"]),
                "{link}"
            );
        }
    }

    #[test]
    fn a_link_without_servers_asks_the_one_in_the_id() {
        assert_eq!(
            parse_room_address("https://matrix.to/#/!abc:example.org"),
            parsed("!abc:example.org", &["example.org"])
        );
        assert_eq!(
            parse_room_address("matrix:r/rust:example.org"),
            parsed("#rust:example.org", &[])
        );
    }

    fn published(main: Option<&str>, others: &[&str]) -> PublishedAddresses {
        PublishedAddresses::new(
            main.map(str::to_owned),
            others.iter().map(|alias| alias.to_string()),
        )
    }

    fn list(aliases: &[&str]) -> Vec<String> {
        aliases.iter().map(|alias| alias.to_string()).collect()
    }

    #[test]
    fn the_main_address_comes_first_and_only_once() {
        let content = serde_json::json!({
            "alias": "#main:x.org",
            "alt_aliases": ["#b:x.org", "#main:x.org", "", "#b:x.org", "#a:x.org", 7],
        });
        let addresses = PublishedAddresses::from_content(&content);
        assert_eq!(addresses.all(), ["#main:x.org", "#b:x.org", "#a:x.org"]);
        assert!(addresses.contains("#a:x.org") && !addresses.contains("#c:x.org"));
        for empty in [Value::Null, serde_json::json!({"alias": ""})] {
            assert_eq!(
                PublishedAddresses::from_content(&empty),
                PublishedAddresses::default()
            );
        }
    }

    #[test]
    fn a_new_main_address_leaves_the_old_one_published() {
        let current = published(Some("#a:x.org"), &["#b:x.org", "#c:x.org"]);
        assert_eq!(
            AddressChange::Main(Some("#c:x.org".to_owned())).apply(&current),
            published(Some("#c:x.org"), &["#a:x.org", "#b:x.org"])
        );
        assert_eq!(
            AddressChange::Main(None).apply(&current),
            published(None, &["#a:x.org", "#b:x.org", "#c:x.org"])
        );
    }

    #[test]
    fn publishing_and_unpublishing_leave_the_main_address_alone() {
        let current = published(Some("#a:x.org"), &["#b:x.org"]);
        let publish = AddressChange::Publish(list(&["#a:x.org", "#b:x.org", "#c:x.org"]));
        assert_eq!(
            publish.apply(&current),
            published(Some("#a:x.org"), &["#b:x.org", "#c:x.org"])
        );
        let unpublish = AddressChange::Unpublish(list(&["#a:x.org", "#b:x.org"]));
        assert_eq!(unpublish.apply(&current), published(Some("#a:x.org"), &[]));
    }

    #[test]
    fn new_addresses_are_on_our_server() {
        let ours = Ok("#lounge:example.org".to_owned());
        for input in [
            "lounge",
            " #lounge ",
            "#lounge:example.org",
            "lounge:example.org",
        ] {
            assert_eq!(local_address(input, "example.org"), ours, "{input:?}");
        }
        assert_eq!(
            local_address("the  big lounge", "localhost:8008"),
            Ok("#the-big-lounge:localhost:8008".to_owned())
        );
        for empty in ["", "  ", "#", "#:example.org"] {
            assert_eq!(
                local_address(empty, "example.org"),
                Err("Enter a name for the address."),
                "{empty:?}"
            );
        }
        assert_eq!(
            local_address("#lounge:other.net", "example.org"),
            Err("Enter only the part before the colon.")
        );
        assert_eq!(
            local_address(&"x".repeat(300), "example.org"),
            Err("That address is too long.")
        );
    }

    #[test]
    fn rejects_what_is_not_a_room() {
        use AddressError::*;
        for (input, error) in [
            ("", Empty),
            ("   ", Empty),
            ("@alice:example.org", IsUser),
            ("https://matrix.to/#/@alice:example.org", IsUser),
            ("matrix:u/alice:example.org", IsUser),
            ("matrix:r/rust", Invalid),
            ("#rust", MissingServer),
            ("https://example.org/rust", UnsupportedLink),
            ("rust:example.org", Invalid),
            ("#ru st:example.org", Invalid),
            ("https://matrix.to/#/", Invalid),
            ("https://matrix.to/#///", Invalid),
            ("https://matrix.to/#/nonsense", Invalid),
        ] {
            assert_eq!(parse_room_address(input), Err(error), "{input:?}");
        }
    }
}
