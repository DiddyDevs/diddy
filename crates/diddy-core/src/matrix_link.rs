//! Links to people, rooms and messages, `https://matrix.to/#/…` and
//! `matrix:…`: in messages, in the "join room" field and from other programs.
//! Anyone can write one, so what is odd about it makes it no link.

use matrix_sdk::ruma::{MatrixToUri, MatrixUri, OwnedServerName, matrix_uri::MatrixId};

use crate::matrix_id::is_matrix_id;
use crate::visible_text::is_hidden_format;

/// More routing servers than this add nothing but request time.
pub(crate) const MAX_VIA: usize = 5;

/// Longer than any link worth having.
const MAX_LINK_BYTES: usize = 2048;

/// The longest an ID may be.
const MAX_ID_BYTES: usize = 255;

/// What a link leads to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MatrixLink {
    /// A person, by their user ID.
    User(String),
    Room(RoomLink),
}

/// A room or space, or a message in it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RoomLink {
    /// A room ID (`!opaque:server`) or alias (`#name:server`).
    pub room: String,
    /// The message to show.
    pub event_id: Option<String>,
    /// Servers that can help join the room, in order of preference.
    pub via: Vec<String>,
}

impl From<&str> for RoomLink {
    /// The room with this ID or alias.
    fn from(room: &str) -> Self {
        Self {
            room: room.to_owned(),
            event_id: None,
            via: Vec::new(),
        }
    }
}

impl RoomLink {
    /// The part of the `matrix.to` link after `https://matrix.to/#/`.
    pub fn path(&self) -> String {
        let mut path = escaped(&self.room);
        if let Some(event_id) = &self.event_id {
            path.push('/');
            path.push_str(&escaped(event_id));
        }
        for (ix, server) in self.via.iter().enumerate() {
            path.push_str(if ix == 0 { "?via=" } else { "&via=" });
            path.push_str(server);
        }
        path
    }

    /// What to join, as the "join room" field takes it: the room, or a link if
    /// that says which servers to ask.
    pub fn address(&self) -> String {
        if self.via.is_empty() {
            return self.room.clone();
        }
        let room = Self {
            event_id: None,
            ..self.clone()
        };
        format!("https://matrix.to/#/{}", room.path())
    }
}

/// `id` without what means something else in a link or in the Markdown around
/// it.
fn escaped(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for c in id.chars() {
        if "%#/?&()[]<>\\\"'`{}".contains(c) {
            out.push_str(&format!("%{:02X}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// What `link` leads to. `None` for any other link, and for one with an ID that
/// cannot exist.
pub fn parse_matrix_link(link: &str) -> Option<MatrixLink> {
    let (kind, rest) = split_kind(link)?;
    if link.len() > MAX_LINK_BYTES || link.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    // An empty segment makes ruma's parser panic.
    let mut segments: Vec<_> = path.split('/').filter(|s| !s.is_empty()).collect();
    if let Kind::Matrix = kind {
        // Some links include the sigil. Other punctuation belongs to the ID.
        for pair in segments.as_chunks_mut::<2>().0 {
            let sigil = match pair[0] {
                "u" | "user" => '@',
                "r" | "room" => '#',
                "roomid" => '!',
                "e" | "event" => '$',
                _ => continue,
            };
            pair[1] = pair[1].strip_prefix(sigil).unwrap_or(pair[1]);
        }
        segments.retain(|s| !s.is_empty());
    }
    // A room with something other than a message behind it is still a room.
    let per_id = kind.segments_per_id();
    let id = [2 * per_id, per_id]
        .into_iter()
        .filter_map(|len| segments.get(..len))
        .find_map(|segments| kind.parse_id(&segments.join("/")))?;
    let room = |room: String, event_id: Option<String>| {
        MatrixLink::Room(RoomLink {
            room,
            event_id,
            via: via_servers(query),
        })
    };
    let link = match id {
        MatrixId::User(id) => MatrixLink::User(id.to_string()),
        MatrixId::Room(id) => room(id.to_string(), None),
        MatrixId::RoomAlias(alias) => room(alias.to_string(), None),
        MatrixId::Event(id, event) => room(id.to_string(), Some(event.to_string())),
        _ => return None,
    };
    let sane = match &link {
        MatrixLink::User(id) => is_matrix_id(id) && is_sane(id),
        MatrixLink::Room(link) => {
            is_matrix_id(&link.room)
                && is_sane(&link.room)
                && link.event_id.as_deref().is_none_or(is_sane)
        }
    };
    sane.then_some(link)
}

/// Whether `text` is a link of the kind [`parse_matrix_link`] reads, right or
/// wrong.
pub fn is_matrix_link(text: &str) -> bool {
    split_kind(text).is_some()
}

#[derive(Clone, Copy)]
enum Kind {
    MatrixTo,
    Matrix,
}

impl Kind {
    /// `!abc:example.org` or `roomid/abc:example.org`.
    fn segments_per_id(self) -> usize {
        match self {
            Self::MatrixTo => 1,
            Self::Matrix => 2,
        }
    }

    /// ruma decodes the percent escapes and validates the IDs. It refuses links
    /// with parameters it does not know, so it gets none.
    fn parse_id(self, path: &str) -> Option<MatrixId> {
        match self {
            Self::MatrixTo => MatrixToUri::parse(&format!("https://matrix.to/#/{path}"))
                .ok()
                .map(|uri| uri.id().clone()),
            Self::Matrix => MatrixUri::parse(&format!("matrix:{path}"))
                .ok()
                .map(|uri| uri.id().clone()),
        }
    }
}

/// The part of a link that says where it leads. `matrix.to` may stand without
/// `https://`, as people copy it.
fn split_kind(link: &str) -> Option<(Kind, &str)> {
    if let Some(rest) = strip_prefix_ignore_case(link, "matrix:") {
        return Some((Kind::Matrix, rest));
    }
    let rest = strip_prefix_ignore_case(link, "https://")
        .or_else(|| strip_prefix_ignore_case(link, "http://"))
        .unwrap_or(link);
    strip_prefix_ignore_case(rest, "matrix.to/#/").map(|rest| (Kind::MatrixTo, rest))
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|start| start.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

/// Whether an ID that ruma accepts is one to act on and to show: it has a name,
/// is not too long, and hides nothing.
fn is_sane(id: &str) -> bool {
    let hides = |c: char| c.is_whitespace() || c.is_control() || is_hidden_format(c);
    id.len() > 1 && id.len() <= MAX_ID_BYTES && !id[1..].starts_with(':') && !id.contains(hides)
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

    fn user(id: &str) -> Option<MatrixLink> {
        Some(MatrixLink::User(id.into()))
    }

    fn room(room: &str, event_id: Option<&str>, via: &[&str]) -> Option<MatrixLink> {
        Some(MatrixLink::Room(RoomLink {
            room: room.into(),
            event_id: event_id.map(str::to_owned),
            via: via.iter().map(|server| server.to_string()).collect(),
        }))
    }

    #[test]
    fn both_kinds_of_links_lead_to_the_same() {
        for (matrix_to, matrix, leads_to) in [
            (
                "https://matrix.to/#/@alice:example.org",
                "matrix:u/alice:example.org",
                user("@alice:example.org"),
            ),
            (
                "https://matrix.to/#/%23rust%3Aexample.org",
                "matrix:r/rust:example.org",
                room("#rust:example.org", None, &[]),
            ),
            (
                "http://matrix.to/#/!abc:example.org?via=a.org&via=b.org",
                "matrix:roomid/abc:example.org?via=a.org&via=b.org",
                room("!abc:example.org", None, &["a.org", "b.org"]),
            ),
            (
                "https://matrix.to/#/!abc:example.org/$Ev_-1?via=a.org",
                "matrix:roomid/abc:example.org/e/Ev_-1?via=a.org",
                room("!abc:example.org", Some("$Ev_-1"), &["a.org"]),
            ),
            (
                "HTTPS://Matrix.to/#/#rust:example.org/%24ev%3Aexample.org",
                "MATRIX:r/rust:example.org/e/ev:example.org",
                room("#rust:example.org", Some("$ev:example.org"), &[]),
            ),
            (
                "matrix.to/#/!31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM/$Ev",
                "matrix:roomid/31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM/event/Ev",
                room(
                    "!31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM",
                    Some("$Ev"),
                    &[],
                ),
            ),
        ] {
            assert_eq!(parse_matrix_link(matrix_to), leads_to, "{matrix_to}");
            assert_eq!(parse_matrix_link(matrix), leads_to, "{matrix}");
        }
    }

    #[test]
    fn matrix_aliases_keep_leading_punctuation() {
        for (written, alias) in [
            ("!team", "!team"),
            ("@team", "@team"),
            ("$team", "$team"),
            ("!!@@$$team", "!!@@$$team"),
            ("%21%21%40%40%24%24team", "!!@@$$team"),
        ] {
            let link = format!("matrix:r/{written}:example.org");
            assert_eq!(
                parse_matrix_link(&link),
                room(&format!("#{alias}:example.org"), None, &[]),
                "{link}"
            );
        }
    }

    #[test]
    fn matrix_links_accept_one_optional_sigil_per_id() {
        for (link, expected) in [
            ("matrix:u/@alice:s.org", user("@alice:s.org")),
            ("matrix:user/@alice:s.org", user("@alice:s.org")),
            ("matrix:room/#rust:s.org", room("#rust:s.org", None, &[])),
            (
                "matrix:roomid/!abc:s.org/e/$ev",
                room("!abc:s.org", Some("$ev"), &[]),
            ),
            (
                "matrix:roomid/!!abc:s.org/event/$$ev",
                room("!!abc:s.org", Some("$$ev"), &[]),
            ),
        ] {
            assert_eq!(parse_matrix_link(link), expected, "{link}");
        }
    }

    #[test]
    fn links_as_people_and_programs_write_them() {
        let abc = |via: &[&str]| room("!abc:s.org", None, via);
        for (link, leads_to) in [
            ("https://matrix.to/#/!abc:s.org/", abc(&[])),
            (
                "https://matrix.to/#//!abc:s.org//?via=a.org",
                abc(&["a.org"]),
            ),
            ("https://matrix.to/#/!abc:s.org/more", abc(&[])),
            ("matrix:roomid/!abc:s.org", abc(&[])),
            ("matrix://roomid/abc:s.org", abc(&[])),
            (
                "matrix:roomid/abc:s.org?action=join&via=a.org",
                abc(&["a.org"]),
            ),
            ("matrix:u/alice:s.org?action=chat", user("@alice:s.org")),
            (
                "https://matrix.to/#/!abc:s.org?client=x&via=a.org&via=not%20a%20server&via=a.org",
                abc(&["a.org"]),
            ),
        ] {
            assert_eq!(parse_matrix_link(link), leads_to, "{link}");
        }
        let many: String = (0..9).map(|n| format!("&via=s{n}.org")).collect();
        let Some(MatrixLink::Room(link)) =
            parse_matrix_link(&format!("https://matrix.to/#/!abc:s.org?{many}"))
        else {
            panic!("no room");
        };
        assert_eq!(link.via.len(), MAX_VIA);
    }

    #[test]
    fn what_leads_nowhere_is_no_link() {
        let long = format!("matrix:r/{}:example.org", "a".repeat(250));
        let longer = format!("matrix:u/a:example.org?{}", "a".repeat(2048));
        for link in [
            "",
            "matrix:",
            "matrix:u",
            "matrix:u/",
            "matrix:u/alice",
            "matrix:r/#123",
            "matrix:x/alice:example.org",
            "matrix:@alice:example.org",
            "matrix:e/event",
            "matrix:u/:example.org",
            "matrix:roomid/abc",
            "matrix:roomid/%2D%2Doption",
            "matrix:roomid/a%0Ab:example.org",
            "matrix:roomid/a%20b:example.org",
            "matrix:r/gnp%E2%80%AE:example.org",
            "matrix:u/alice:example.org\u{7}",
            "matrix:u/%FF:example.org",
            "https://matrix.to/",
            "https://matrix.to/#/",
            // These made ruma's parser panic.
            "https://matrix.to/#///",
            "https://matrix.to/#///$event",
            "https://matrix.to/#/nonsense//",
            "https://matrix.to/#/#123",
            "https://matrix.to/#/$event",
            "https://matrix.to/#/!abc:s.org /$event",
            "https://matrix.to.example.org/#/@alice:example.org",
            "https://example.org/#/@alice:example.org",
            "mailto:alice@example.org",
            "@alice:example.org",
            &long,
            &longer,
        ] {
            assert_eq!(parse_matrix_link(link), None, "{link:?}");
        }
    }

    #[test]
    fn a_link_written_again_leads_to_the_same() {
        for (link, path) in [
            ("https://matrix.to/#/!abc:s.org", "!abc:s.org"),
            (
                "matrix:roomid/abc:s.org/e/Ev?via=a.org&via=b.org",
                "!abc:s.org/$Ev?via=a.org&via=b.org",
            ),
            ("matrix:r/rust:s.org", "%23rust:s.org"),
            (
                "matrix:r/a%2Fb%25(c)%5D%3F:s.org",
                "%23a%2Fb%25%28c%29%5D%3F:s.org",
            ),
        ] {
            let Some(MatrixLink::Room(room)) = parse_matrix_link(link) else {
                panic!("{link}");
            };
            assert_eq!(room.path(), path);
            let again = format!("https://matrix.to/#/{path}");
            assert_eq!(parse_matrix_link(&again), Some(MatrixLink::Room(room)));
        }
    }

    #[test]
    fn the_address_to_join_keeps_the_servers_and_leaves_the_message() {
        let address = |link: &str| match parse_matrix_link(link) {
            Some(MatrixLink::Room(room)) => room.address(),
            other => panic!("{other:?}"),
        };
        assert_eq!(address("matrix:r/rust:s.org/e/Ev"), "#rust:s.org");
        assert_eq!(
            address("matrix:roomid/abc:s.org/e/Ev?via=a.org"),
            "https://matrix.to/#/!abc:s.org?via=a.org"
        );
    }
}
