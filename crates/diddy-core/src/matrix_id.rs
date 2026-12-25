//! Where a user ID, room ID or room alias stands in what people write. `@`,
//! `#` and `!` start other words as well: "#123", "@ 5pm", "!important".

use matrix_sdk::ruma::{RoomOrAliasId, ServerName, UserId};

/// The user ID (`@name:server`), room alias (`#name:server`) or room ID that
/// `text` starts with. It ends where the server's name does, so what follows
/// may be punctuation or a word of a script without spaces. By the rules of
/// the specification, and two of our own for prose: the name is not empty, and
/// the server is not the minutes of a time ("@12:30").
pub fn leading_matrix_id(text: &str) -> Option<&str> {
    if let Some(id) = leading_hashed_room_id(text) {
        return Some(id);
    }
    if !text.starts_with(['@', '#', '!']) {
        return None;
    }
    let colon = text.find(':')?;
    let server = leading_server(&text[colon + 1..])?;
    let id = &text[..colon + 1 + server.len()];
    let known = if id.starts_with('@') {
        UserId::parse(id).is_ok()
    } else {
        RoomOrAliasId::parse(id).is_ok()
    };
    let written = colon > 1 && id.len() <= MAX_ID_BYTES && !id.contains(char::is_whitespace);
    (known && written).then_some(id)
}

/// The specification's limit, which the SDK has the parser not check.
const MAX_ID_BYTES: usize = 255;

/// How long the hash is that newer rooms (version 12 and up) have for an ID:
/// 32 bytes in Base64.
const ROOM_HASH_LEN: usize = 43;

/// A room ID without a server, `!` and a hash. Nothing else without a server
/// is one, or every word behind a `!` would be.
fn leading_hashed_room_id(text: &str) -> Option<&str> {
    let hash = text.strip_prefix('!')?;
    let len = hash
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
        .unwrap_or(hash.len());
    // An older ID can be as long before its server.
    let has_server = hash[len..]
        .strip_prefix(':')
        .is_some_and(|rest| leading_server(rest).is_some());
    (len == ROOM_HASH_LEN && !has_server && ends_here(&hash[len..])).then(|| &text[..=len])
}

/// The server name that `text` starts with, without the punctuation of the
/// sentence around it.
fn leading_server(text: &str) -> Option<&str> {
    let host = if text.starts_with('[') {
        text.find(']')? + 1
    } else {
        let end = text
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.')))
            .unwrap_or(text.len());
        let host = text[..end].trim_end_matches(['-', '.']);
        // "@12:30pm": no server is named like that.
        if host.starts_with(|c: char| c.is_ascii_digit()) && !host.contains('.') {
            return None;
        }
        host.len()
    };
    let port = text[host..].strip_prefix(':').map_or(0, |port| {
        port.len() - port.trim_start_matches(|c: char| c.is_ascii_digit()).len()
    });
    let end = if port == 0 { host } else { host + 1 + port };
    let server = &text[..end];
    (ServerName::parse(server).is_ok() && ends_here(&text[end..])).then_some(server)
}

/// Whether an ID can end before `rest`: not in the middle of a word, a path or
/// a link ("@a:exämple.org", "#see:https://example.org").
fn ends_here(rest: &str) -> bool {
    let next = rest.trim_start_matches(['.', '-', ':']);
    !next.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '/' | '_' | '@'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_matrix_id(text: &str) -> bool {
        leading_matrix_id(text) == Some(text)
    }

    const HASHED: &str = "!31hneApxJ_1o-63DmFrpeqnkFfWppnzWso1JvH3ogLM";

    #[test]
    fn ids_need_a_server() {
        for id in [
            "@alice:example.org",
            "@Alice.B=c/d+e:example.org",
            "#rust:example.org",
            "#räume-für_alle:example.org",
            "!abc:example.org",
            "!Ab_-c/$:example.org:8448",
            "@alice:localhost",
            "@alice:synapse",
            "@alice:192.168.0.1:8008",
            "@alice:[2001:db8::1]:8008",
        ] {
            assert!(is_matrix_id(id), "{id:?}");
        }
        for word in [
            "",
            "@",
            "#",
            "!",
            "#123",
            "#general",
            "@alice",
            "!important",
            "#:example.org",
            "@alice:",
            "@alice: hi",
            "@al ice:example.org",
            "@alice:example.org:99999",
            "@alice:exa_mple.org",
            "alice@example.org",
            "$event:example.org",
        ] {
            assert_eq!(leading_matrix_id(word), None, "{word:?}");
        }
        let long = format!("#{}:example.org", "a".repeat(250));
        assert_eq!(leading_matrix_id(&long), None);
    }

    #[test]
    fn a_time_is_no_id() {
        for time in ["@12:30", "@5:30pm", "#1:2", "!10:00:00"] {
            assert_eq!(leading_matrix_id(time), None, "{time:?}");
        }
    }

    #[test]
    fn a_room_id_without_a_server_is_a_hash() {
        assert!(is_matrix_id(HASHED));
        for end in ["", ".", "!", ")", ": hello", ":", "、または"] {
            let text = format!("{HASHED}{end}");
            assert_eq!(leading_matrix_id(&text), Some(HASHED), "{text:?}");
        }
        assert_eq!(leading_matrix_id(&HASHED[..43]), None);
        assert_eq!(leading_matrix_id(&format!("{HASHED}x")), None);
        assert_eq!(leading_matrix_id(&HASHED.replace('!', "#")), None);
        assert_eq!(leading_matrix_id(&HASHED.replace('_', "+")), None);
        let with_server = format!("{HASHED}:example.org");
        assert_eq!(leading_matrix_id(&with_server), Some(&*with_server));
    }

    #[test]
    fn an_id_ends_with_its_server() {
        for end in [
            ".",
            ",",
            "...",
            ")",
            "].",
            ">",
            "'s",
            "“",
            "、よろしく",
            "!?",
            ":",
            " hi",
            "-",
            "*",
        ] {
            let text = format!("@alice:example.org{end}");
            assert_eq!(
                leading_matrix_id(&text),
                Some("@alice:example.org"),
                "{text:?}"
            );
        }
        // Where it goes on it is something else.
        for text in [
            "@alice:exämple.org",
            "@alice:example.über.org",
            "@alice:example.orgさん",
            "#see:https://example.org",
            "#path:example.org/x",
            "@alice:example_org",
        ] {
            assert_eq!(leading_matrix_id(text), None, "{text:?}");
        }
    }
}
