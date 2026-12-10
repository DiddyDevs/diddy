//! What the "join room" field accepts: an alias, a room ID or a `matrix.to`
//! link, including the `via` servers of a link.

use matrix_sdk::ruma::{MatrixToUri, OwnedServerName, RoomId, RoomOrAliasId, matrix_uri::MatrixId};

/// More routing servers than this add nothing but request time.
const MAX_VIA: usize = 5;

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
    /// A web link that is not a `matrix.to` link.
    UnsupportedLink,
    Invalid,
}

impl AddressError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "Enter a room address, like #room:example.org.",
            Self::IsUser => {
                "That is a person, not a room. Start a direct message with them instead."
            }
            Self::MissingServer => "Add the server to the address, like #room:example.org.",
            Self::UnsupportedLink => "Only matrix.to links can be used to join a room.",
            Self::Invalid => {
                "That is not a room address. Use #room:example.org, a room ID or a matrix.to link."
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
    if let Some(rest) = strip_matrix_to(input) {
        return parse_matrix_to(rest);
    }
    if input.contains("://") {
        return Err(AddressError::UnsupportedLink);
    }
    match input.chars().next() {
        Some('@') => Err(AddressError::IsUser),
        Some('#') if !input.contains(':') => Err(AddressError::MissingServer),
        Some('#' | '!') if !input.contains(char::is_whitespace) => {
            let id = RoomOrAliasId::parse(input).map_err(|_| AddressError::Invalid)?;
            // An ID alone does not say where the room is; its server is the
            // best guess. Newer room versions have IDs without one.
            let via = if id.is_room_id() {
                id.server_name()
                    .map(|server| vec![server.to_string()])
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            Ok(RoomAddress {
                target: id.to_string(),
                via,
            })
        }
        _ => Err(AddressError::Invalid),
    }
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

/// The part after `matrix.to/#/`, with or without the scheme.
fn strip_matrix_to(input: &str) -> Option<&str> {
    let without_scheme = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .unwrap_or(input);
    without_scheme.strip_prefix("matrix.to/#/")
}

/// Real links carry extra path segments (an event to jump to) and query
/// parameters of their own, which ruma's parser rejects, so only the room and
/// the `via` servers are taken from them.
fn parse_matrix_to(rest: &str) -> Result<RoomAddress, AddressError> {
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let room = path
        .split('/')
        .find(|segment| !segment.is_empty())
        .ok_or(AddressError::Invalid)?;
    // ruma decodes the percent escapes and validates the identifier.
    let uri = MatrixToUri::parse(&format!("https://matrix.to/#/{room}"))
        .map_err(|_| AddressError::Invalid)?;
    let target = match uri.id() {
        MatrixId::Room(id) => id.to_string(),
        MatrixId::RoomAlias(alias) => alias.to_string(),
        MatrixId::User(_) => return Err(AddressError::IsUser),
        _ => return Err(AddressError::Invalid),
    };
    Ok(RoomAddress {
        target,
        via: via_servers(query),
    })
}

/// The valid, distinct `via` parameters of a query string.
fn via_servers(query: &str) -> Vec<String> {
    let Ok(url) = reqwest::Url::parse(&format!("https://matrix.to/?{query}")) else {
        return Vec::new();
    };
    let mut servers: Vec<String> = Vec::new();
    for (key, value) in url.query_pairs() {
        if key == "via"
            && OwnedServerName::try_from(value.as_ref()).is_ok()
            && !servers.iter().any(|server| server == value.as_ref())
            && servers.len() < MAX_VIA
        {
            servers.push(value.into_owned());
        }
    }
    servers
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
        assert_eq!(
            parse_room_address("https://matrix.to/#/!abc:example.org/$event?via=a.org"),
            parsed("!abc:example.org", &["a.org"])
        );
    }

    #[test]
    fn unknown_parameters_and_bad_via_servers_are_ignored() {
        assert_eq!(
            parse_room_address(
                "https://matrix.to/#/!abc:s.org?client=x&via=a.org&via=not%20a%20server&via=a.org"
            ),
            parsed("!abc:s.org", &["a.org"])
        );
        let many: String = (0..9).map(|n| format!("&via=s{n}.org")).collect();
        let link = format!("https://matrix.to/#/!abc:s.org?{many}");
        assert_eq!(parse_room_address(&link).map(|a| a.via.len()), Ok(MAX_VIA));
    }

    #[test]
    fn rejects_what_is_not_a_room() {
        use AddressError::*;
        for (input, error) in [
            ("", Empty),
            ("   ", Empty),
            ("@alice:example.org", IsUser),
            ("https://matrix.to/#/@alice:example.org", IsUser),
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
