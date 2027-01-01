//! Diagnostic reports (#686): a copy of the log files in which everything that
//! identifies a person, a room or a server is replaced by a stable
//! placeholder, so a user can attach it to a public issue.
//!
//! The same thing always gets the same placeholder within one report, so the
//! report stays readable: `@user1` is the same account on every line, and
//! `!room2` the same room in both log files. Numbers follow the first
//! appearance in the text, oldest log first.
//!
//! What is replaced:
//!
//! | Found                                  | Becomes                           |
//! |----------------------------------------|-----------------------------------|
//! | Matrix user IDs `@a:example.org`       | `@user1`                          |
//! | Room IDs `!a:example.org`              | `!room1`                          |
//! | Room aliases `#a:example.org`          | `#alias1`                         |
//! | Event IDs `$…`                         | `$event1`                         |
//! | URLs, paths of the Matrix API          | `https://server1/_matrix/client/v3/rooms/…` |
//! | Server names and host names            | `server1`                         |
//! | E-mail addresses                       | `email1`                          |
//! | IP addresses                           | `ip1`                             |
//! | Access tokens, passwords, secrets      | `token1`                          |
//! | Session of an authentication challenge | `token1`                          |
//! | The user name in a path of the profile | `user`                            |
//!
//! Message texts are not in the logs to begin with. This is a filter for what
//! the logs do hold, not a guarantee for text that Diddy does not log today:
//! the dialog says so and shows the report before it is saved.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;

use regex::{Captures, Regex};

/// A part of the server name: letters, digits and hyphens.
const LABEL: &str = r"[A-Za-z0-9](?:[A-Za-z0-9\-]*[A-Za-z0-9])?";
/// The localpart of a Matrix identifier.
const LOCAL: &str = r"[A-Za-z0-9._=/+\-]+";

/// A server name as in Matrix identifiers: a host name or IP literal and an
/// optional port.
fn server_pattern() -> String {
    format!(r"(?:\[[0-9A-Fa-f:.]+\]|{LABEL}(?:\.{LABEL})*)(?::[0-9]{{1,5}})?")
}

/// One pattern with a named group per kind of detail. At one position the
/// first alternative wins, so the longer kinds come before the ones that
/// could match a part of them; the earlier a match starts, the sooner it is
/// taken, so a URL swallows the host name and paths inside it.
static DETAILS: LazyLock<Regex> = LazyLock::new(|| {
    let server = server_pattern();
    let parts = [
        // The URL ends at whitespace and quotes; closing brackets are cut off
        // again afterwards when they do not belong to it.
        r#"(?P<url>https?://[^\s"'<>`{}|\\^)]+)"#.to_owned(),
        r"(?P<email>[A-Za-z0-9._%+\-]+@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*\.[A-Za-z]{2,})"
            .to_owned(),
        format!(r"(?P<user>@{LOCAL}:{server})"),
        format!(r"(?P<room>![A-Za-z0-9._=/+\-]+:{server}|![A-Za-z0-9_\-]{{40,}})"),
        format!(r"(?P<alias>\#{LOCAL}:{server})"),
        format!(r"(?P<event>\$[A-Za-z0-9._=/+\-]+:{server}|\$[A-Za-z0-9_=/+\-]{{20,}})"),
        // `Authorization: Bearer …`, `access_token=…`, `password: "…"`.
        r#"(?P<header>(?i:authorization)["']?[ \t]*[=:][ \t]*["']?(?:(?i:bearer|basic)[ \t]+)?)(?P<headervalue>[^\s"'&,;)}\]]+)"#.to_owned(),
        r#"(?P<bearer>\b(?i:bearer)[ \t]+)(?P<bearervalue>[A-Za-z0-9._~+/\-]{8,}=*)"#.to_owned(),
        // `session: Some("…")` and `"session":"…"`, as a challenge of
        // user-interactive authentication has it, also escaped in a string.
        // Only a quoted value: "session: expired" is prose.
        r#"(?P<challenge>\bsession(?:\\?["'])?[ \t]*[=:][ \t]*(?:Some\()?\\?["'])(?P<challengevalue>[^"'\\\s]+)"#.to_owned(),
        // A quoted secret can contain separators and escaped quotes. Keep
        // the fallback for unquoted values and truncated log lines.
        concat!(
            r#"\b[A-Za-z_]*(?i:token|password|passphrase|secret)\b["']?[ \t]*[=:][ \t]*"#,
            r#"(?:"(?P<double>(?:[^"\\\r\n]|\\[^\r\n])*)"|'(?P<single>(?:[^'\\\r\n]|\\[^\r\n])*)'"#,
            r#"|["']?(?P<keyvalue>[^\s"'&,;)}\]]+))"#,
        ).to_owned(),
        r"(?P<prefixed>\b(?:syt|mat|mct|mar|sk)_[A-Za-z0-9_\-]{10,}|\b(?:curve25519|ed25519):[A-Za-z0-9+/_=\-]{20,})".to_owned(),
        r"(?P<jwt>\beyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]*)".to_owned(),
        r#"(?P<path>/_matrix/[^\s"'<>`{}|\\^)]*)"#.to_owned(),
        r#"(?P<home>(?:/home/|/Users/|[A-Za-z]:(?:[\\/])+Users(?:[\\/])+))(?P<homename>[^\s/\\"']+)"#.to_owned(),
        r"(?P<ip4>\b[0-9]{1,3}(?:\.[0-9]{1,3}){3}\b)".to_owned(),
        r"(?P<ip6>[0-9A-Fa-f]*(?::[0-9A-Fa-f]*){2,})".to_owned(),
        format!(r"(?P<domain>\b(?:{LABEL}\.)+[A-Za-z]{{2,24}}\b(?::[0-9]{{1,5}})?)"),
        // A secret that no other rule knows: long, with letters and digits (not
        // a path, which has slashes).
        r"(?P<secret>[A-Za-z0-9_\-]{40,})".to_owned(),
    ];
    Regex::new(&parts.join("|")).expect("the redaction pattern is valid")
});

/// Endings of file names: `src/lib.rs` and `libfoo.so` are not servers.
const FILE_EXTENSIONS: &[&str] = &[
    "a", "bat", "bin", "c", "cc", "cfg", "conf", "cpp", "css", "db", "deb", "dll", "dylib", "exe",
    "gif", "gz", "h", "hpp", "html", "ico", "ini", "jpeg", "jpg", "js", "json", "lib", "lock",
    "log", "md", "mp3", "mp4", "ogg", "old", "part", "pdf", "png", "py", "rlib", "rpm", "rs", "sh",
    "shm", "so", "sqlite", "svg", "tar", "tmp", "toml", "ts", "txt", "wal", "wasm", "wav", "webm",
    "webp", "xml", "yaml", "yml", "zip",
];

/// First parts of names that are written from the most general part on, like
/// Matrix event types (`m.room.message`) and interfaces (`org.matrix.…`).
const REVERSE_DOMAINS: &[&str] = &["m", "org", "com", "net", "io", "im"];

/// The numbers handed out for one kind of detail.
#[derive(Default)]
struct Numbering(HashMap<String, usize>);

impl Numbering {
    /// The number of `key`, the next free one the first time.
    fn number(&mut self, key: &str) -> usize {
        let next = self.0.len() + 1;
        *self.0.entry(key.to_owned()).or_insert(next)
    }
}

/// Replaces details by placeholders. One value is meant for a whole report, so
/// that a placeholder means the same thing in all of it.
#[derive(Default)]
pub struct Redactor {
    users: Numbering,
    rooms: Numbering,
    aliases: Numbering,
    events: Numbering,
    servers: Numbering,
    emails: Numbering,
    addresses: Numbering,
    tokens: Numbering,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// `text` without the details listed in the module's documentation.
    pub fn redact(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for captures in DETAILS.captures_iter(text) {
            let whole = captures.get(0).expect("a match has a whole");
            out.push_str(&text[last..whole.start()]);
            match self.replacement(text, &captures) {
                Some((replacement, kept_from)) => {
                    out.push_str(&replacement);
                    last = kept_from.unwrap_or(whole.end());
                }
                None => {
                    out.push_str(whole.as_str());
                    last = whole.end();
                }
            }
        }
        out.push_str(&text[last..]);
        out
    }

    /// What replaces the match, and where the text goes on if that is before
    /// the match ends (a URL gives back the punctuation behind it). `None`
    /// keeps the match as it is.
    fn replacement(&mut self, text: &str, c: &Captures) -> Option<(String, Option<usize>)> {
        let whole = c.get(0)?;
        let before = text[..whole.start()].chars().next_back();
        let after_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let text_of = |name: &str| c.name(name).map(|m| m.as_str());

        if let Some(url) = text_of("url") {
            let trimmed = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
            let kept_from = (trimmed.len() != url.len()).then(|| whole.start() + trimmed.len());
            return Some((self.url(trimmed), kept_from));
        }
        if let Some(email) = text_of("email") {
            let number = self.emails.number(&email.to_ascii_lowercase());
            return Some((format!("email{number}"), None));
        }
        // A word in front means the sign belongs to something else (`C#`,
        // `wow!`, `$HOME`).
        if text_of("user").is_some() || text_of("room").is_some() || text_of("alias").is_some() {
            if after_word(before) {
                return None;
            }
            if let Some(user) = text_of("user") {
                self.note_server_of(user);
                return Some((format!("@user{}", self.users.number(user)), None));
            }
            if let Some(room) = text_of("room") {
                self.note_server_of(room);
                return Some((format!("!room{}", self.rooms.number(room)), None));
            }
            let alias = text_of("alias")?;
            self.note_server_of(alias);
            return Some((format!("#alias{}", self.aliases.number(alias)), None));
        }
        if let Some(event) = text_of("event") {
            if after_word(before) {
                return None;
            }
            self.note_server_of(event);
            return Some((format!("$event{}", self.events.number(event)), None));
        }
        if let (Some(header), Some(value)) = (text_of("header"), text_of("headervalue")) {
            return Some((format!("{header}{}", self.token(value)), None));
        }
        if let (Some(bearer), Some(value)) = (text_of("bearer"), text_of("bearervalue")) {
            return Some((format!("{bearer}{}", self.token(value)), None));
        }
        if let (Some(challenge), Some(value)) = (text_of("challenge"), text_of("challengevalue")) {
            return Some((format!("{challenge}{}", self.token(value)), None));
        }
        if let Some(value) = c
            .name("double")
            .or_else(|| c.name("single"))
            .or_else(|| c.name("keyvalue"))
        {
            if value.is_empty() || is_placeholder(value.as_str()) {
                return None;
            }
            let prefix = &text[whole.start()..value.start()];
            return Some((
                format!("{prefix}{}", self.token(value.as_str())),
                Some(value.end()),
            ));
        }
        if let Some(token) = text_of("prefixed").or_else(|| text_of("jwt")) {
            return Some((self.token(token), None));
        }
        if let Some(path) = text_of("path") {
            let trimmed = path.trim_end_matches(['.', ',', ';', ':', '!', '?']);
            let kept_from = (trimmed.len() != path.len()).then(|| whole.start() + trimmed.len());
            return Some((matrix_path(trimmed), kept_from));
        }
        if let (Some(home), Some(_)) = (text_of("home"), text_of("homename")) {
            return Some((format!("{home}user"), None));
        }
        if let Some(address) = text_of("ip4") {
            address.parse::<Ipv4Addr>().ok()?;
            return Some((self.address(address), None));
        }
        if let Some(address) = text_of("ip6") {
            // A time (`11:04:05`) and a Rust path (`a::b`) look like short
            // addresses, so only the long forms count.
            let colons = address.matches(':').count();
            if after_word(before) || colons < 3 || address.parse::<Ipv6Addr>().is_err() {
                return None;
            }
            return Some((self.address(address), None));
        }
        if let Some(domain) = text_of("domain") {
            let next = text[whole.end()..].chars().next();
            let in_a_path = before.is_some_and(|c| matches!(c, '/' | '\\' | '.' | '_' | '-'));
            if in_a_path || next == Some('(') || text[whole.end()..].starts_with("::") {
                return None;
            }
            let host = domain.split(':').next().unwrap_or(domain);
            // `m.room.message`, `org.matrix.msc3575`, `org.freedesktop.portal`:
            // names of events and interfaces, written from the other end.
            let first = host.split('.').next().unwrap_or("").to_ascii_lowercase();
            if REVERSE_DOMAINS.contains(&first.as_str()) {
                return None;
            }
            let extension = host.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            if FILE_EXTENSIONS.contains(&extension.as_str()) {
                return None;
            }
            return Some((self.server(host), None));
        }
        if let Some(secret) = text_of("secret") {
            let has_letter = secret.chars().any(|c| c.is_ascii_alphabetic());
            let has_digit = secret.chars().any(|c| c.is_ascii_digit());
            // A directory name in a path is long, but not a secret.
            let in_a_path = before.is_some_and(|c| matches!(c, '/' | '\\'));
            if !(has_letter && has_digit) || in_a_path || is_placeholder(secret) {
                return None;
            }
            return Some((self.token(secret), None));
        }
        None
    }

    /// Numbers the server of an identifier, so that it is the same
    /// `serverN` as the one a URL or a bare host name gets.
    fn note_server_of(&mut self, identifier: &str) {
        if let Some((_, server)) = identifier.split_once(':') {
            let host = server_host(server);
            if !host.is_empty() {
                self.server(host);
            }
        }
    }

    /// `serverN` for a host name; IP addresses and `localhost` have their own
    /// handling.
    fn server(&mut self, host: &str) -> String {
        let host = host.to_ascii_lowercase();
        if is_placeholder(&host) || host == "localhost" {
            return host;
        }
        if host.parse::<IpAddr>().is_ok() {
            return self.address(&host);
        }
        format!("server{}", self.servers.number(&host))
    }

    fn address(&mut self, address: &str) -> String {
        format!("ip{}", self.addresses.number(&address.to_ascii_lowercase()))
    }

    fn token(&mut self, value: &str) -> String {
        if is_placeholder(value) {
            return value.to_owned();
        }
        format!("token{}", self.tokens.number(value))
    }

    /// A URL as `scheme://server1/…`: the host is a placeholder, no query,
    /// and from the path only the endpoint of the Matrix API stays.
    fn url(&mut self, url: &str) -> String {
        let (scheme, rest) = url.split_once("://").unwrap_or(("https", url));
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        // No `user:password@`.
        let authority = authority.rsplit('@').next().unwrap_or(authority);
        let host = server_host(authority);
        let host = if host.is_empty() {
            String::new()
        } else {
            self.server(host.trim_matches(['[', ']']))
        };
        let path = tail.split(['?', '#']).next().unwrap_or("");
        let path = if path.starts_with("/_matrix/") {
            matrix_path(path)
        } else if path.is_empty() || path == "/" {
            String::new()
        } else {
            "/…".to_owned()
        };
        format!("{}://{host}{path}", scheme.to_ascii_lowercase())
    }
}

/// The host of a server name without its port: `matrix.org:8448` is
/// `matrix.org`, `[::1]:8008` is `[::1]`.
fn server_host(server: &str) -> &str {
    if server.starts_with('[') {
        return server.split_inclusive(']').next().unwrap_or(server);
    }
    server.split(':').next().unwrap_or(server)
}

/// Whether the text is one of the placeholders already (`server3`, `ip1`,
/// `token2`), so redacting a redacted text changes nothing.
fn is_placeholder(text: &str) -> bool {
    ["server", "ip", "token", "email"].iter().any(|prefix| {
        text.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// A path of the Matrix API as far as it names the endpoint:
/// `/_matrix/client/v3/rooms/!a:b/send/m.room.message/1?x=1` becomes
/// `/_matrix/client/v3/rooms/…`. What follows (identifiers, transaction IDs,
/// the query) says who and where.
fn matrix_path(path: &str) -> String {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // `_matrix`, the API, its version and the endpoint.
    const KEPT: usize = 4;
    let mut out = String::new();
    for (index, segment) in segments.iter().take(KEPT).enumerate() {
        let word = segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
        if index >= 1 && !word {
            out.push_str("/…");
            return out;
        }
        out.push('/');
        out.push_str(segment);
    }
    if segments.len() > KEPT {
        out.push_str("/…");
    }
    out
}

/// A log file as it is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogText {
    /// The name of the file, for the heading in the report.
    pub name: String,
    pub text: String,
}

/// A report: the header and the log files one after the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub text: String,
    /// Lines of `text`.
    pub lines: usize,
}

/// The log files as one report. With `redact` the details of the logs are
/// replaced (the files in the order given, so numbers follow the oldest
/// file); without it the logs stay as they are and the header says so.
pub fn build_report(files: &[LogText], redact: bool) -> Report {
    let mut redactor = Redactor::new();
    let mut text = format!(
        "Diddy diagnostic report\nVersion: {}\nSystem: {} {}\nIdentifying details: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if redact {
            "replaced by placeholders (@user1, !room1, server1, …)"
        } else {
            "NOT removed"
        },
    );
    if files.is_empty() {
        text.push_str("\nThere are no log files yet.\n");
    }
    for file in files {
        let body = if redact {
            redactor.redact(&file.text)
        } else {
            file.text.clone()
        };
        text.push_str(&format!(
            "\n===== {} ({} lines) =====\n",
            file.name,
            body.lines().count()
        ));
        text.push_str(&body);
        if !body.ends_with('\n') && !body.is_empty() {
            text.push('\n');
        }
    }
    let lines = text.lines().count();
    Report { text, lines }
}

/// The end of `text` that fits in `max` bytes, starting at a line.
pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    match text[start..].find('\n') {
        Some(newline) => &text[start + newline + 1..],
        None => &text[start..],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redact(text: &str) -> String {
        Redactor::new().redact(text)
    }

    #[test]
    fn user_ids_get_a_stable_number_each() {
        let out =
            redact("@alice:example.org joined, @bob:example.org left, @alice:example.org back");
        assert_eq!(out, "@user1 joined, @user2 left, @user1 back");
    }

    #[test]
    fn room_ids_aliases_and_events_are_numbered_apart() {
        let out = redact(
            "room !abcDEF:example.org alias #general:example.org event $Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MA again !abcDEF:example.org",
        );
        assert_eq!(out, "room !room1 alias #alias1 event $event1 again !room1");
    }

    #[test]
    fn room_ids_of_the_newer_format_have_no_server() {
        let id = "!".to_owned() + &"aB3_-".repeat(9)[..43];
        assert_eq!(redact(&format!("in {id}.")), "in !room1.");
        // A word after an exclamation mark is a word.
        assert_eq!(redact("Failed! important: no"), "Failed! important: no");
    }

    #[test]
    fn the_server_of_an_identifier_is_the_server_of_the_same_name_elsewhere() {
        let out = redact(
            "@alice:matrix.example.org asked https://matrix.example.org/_matrix/client/v3/sync via matrix.example.org:8448 and chat.other.net",
        );
        assert_eq!(
            out,
            "@user1 asked https://server1/_matrix/client/v3/sync via server1 and server2"
        );
    }

    #[test]
    fn urls_lose_their_host_path_query_and_login() {
        assert_eq!(
            redact(
                r#"GET uri="https://u:pw@Example.org:8448/_matrix/client/v3/rooms/%21abc%3Ax/send/m.room.message/m123?access_token=abc&x=1" status=200"#
            ),
            r#"GET uri="https://server1/_matrix/client/v3/rooms/…" status=200"#
        );
        assert_eq!(
            redact("see https://example.com/docs/page.html?id=7#top, then"),
            "see https://server1/…, then"
        );
        assert_eq!(redact("https://example.com/ ok"), "https://server1 ok");
        assert_eq!(redact("http://[2001:db8::1]:8008/x"), "http://ip1/…");
        assert_eq!(
            redact("http://localhost:8765/.well-known"),
            "http://localhost/…"
        );
    }

    #[test]
    fn matrix_request_paths_keep_only_the_endpoint() {
        assert_eq!(
            redact("failed /_matrix/client/v3/user/@a:b.org/filter/1: boom"),
            "failed /_matrix/client/v3/user/…: boom"
        );
        assert_eq!(
            redact("GET /_matrix/client/v3/sync?since=s72594_4483_1934&timeout=30000 -> 200"),
            "GET /_matrix/client/v3/sync -> 200"
        );
        assert_eq!(
            redact("/_matrix/media/v3/download/example.org/AbCdEf"),
            "/_matrix/media/v3/download/…"
        );
        assert_eq!(
            redact("/_matrix/client/versions"),
            "/_matrix/client/versions"
        );
    }

    #[test]
    fn emails_are_replaced_before_anything_else_sees_them() {
        assert_eq!(
            redact(
                "mail Alice.Smith+x@Example.org, again alice.smith+x@example.org and bob@example.org"
            ),
            "mail email1, again email1 and email2"
        );
    }

    #[test]
    fn ip_addresses_of_both_kinds() {
        assert_eq!(
            redact("from 203.0.113.7:8448 to 203.0.113.9 and 203.0.113.7"),
            "from ip1:8448 to ip2 and ip1"
        );
        assert_eq!(
            redact("peer [2001:db8:85a3::8a2e:370:7334]:443 and 2001:db8:85a3::8a2e:370:7334"),
            "peer [ip1]:443 and ip1"
        );
        // Not addresses: out-of-range numbers, a version, times, Rust paths.
        assert_eq!(redact("999.1.1.1 and 300.2.3.4"), "999.1.1.1 and 300.2.3.4");
        assert_eq!(
            redact("at 11:04:05.262 in a::b::c::d"),
            "at 11:04:05.262 in a::b::c::d"
        );
    }

    #[test]
    fn tokens_in_every_usual_shape() {
        assert_eq!(
            redact("Authorization: Bearer syt_YWxpY2U_AbCdEfGhIj_0aBcDe"),
            "Authorization: Bearer token1"
        );
        assert_eq!(
            redact(r#"access_token="s3cr3t-value", password: hunter2 refresh_token=r1"#),
            r#"access_token="token1", password: token2 refresh_token=token3"#
        );
        assert_eq!(
            redact("login_token=abc and Bearer abcdefgh12345 and syt_bGl0dGxl_aaaaaaaaaaaa_bbbb"),
            "login_token=token1 and Bearer token2 and token3"
        );
        assert_eq!(
            redact("jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMiJ9.c2ln end"),
            "jwt token1 end"
        );
        // The same secret keeps its number.
        assert_eq!(
            redact("token=aaa; token=bbb; token=aaa"),
            "token=token1; token=token2; token=token1"
        );
    }

    #[test]
    fn quoted_secrets_include_spaces_and_punctuation() {
        assert_eq!(
            redact(
                r#"password: "correct horse battery staple" passphrase='a, b;&)]} c' status=ok"#
            ),
            r#"password: "token1" passphrase='token2' status=ok"#
        );
        assert_eq!(
            redact(r#"secret='it\'s private' token="abc" password=abc&keep=yes"#),
            r#"secret='token1' token="token2" password=token2&keep=yes"#
        );
    }

    #[test]
    fn escaped_quotes_in_json_secrets_leave_adjacent_fields_intact() {
        assert_eq!(
            redact(
                r#"{"password":"say \"hello\" again","mode":"read only","passphrase":"ends \\"}"#
            ),
            r#"{"password":"token1","mode":"read only","passphrase":"token2"}"#
        );
    }

    #[test]
    fn long_unknown_secrets_are_caught_but_identifiers_are_not() {
        let secret = "kJ8sd0Ak29xLq1Zp7Rt4Vb6Nm3Cw5Ye2Hu9Gf8Ds1";
        assert_eq!(redact(&format!("key {secret} end")), "key token1 end");
        // Without a digit it is a long word.
        let word = "an_extremely_long_function_name_that_goes_on_and_on";
        assert_eq!(redact(word), word);
    }

    #[test]
    fn file_names_and_code_locations_are_not_servers() {
        let line = "WARN crates/diddy-core/src/sync.rs:123 loaded app.log.old and libwebrtc.so from Cargo.toml: v1.2.3";
        assert_eq!(redact(line), line);
        assert_eq!(
            redact("self.config.unwrap() and foo.bar(x)"),
            "self.config.unwrap() and foo.bar(x)"
        );
    }

    #[test]
    fn event_types_and_interface_names_are_not_servers() {
        let line = r#"types ["m.room.create", "m.call.member", "org.matrix.msc3401.call"] on org.freedesktop.portal.Desktop in io.element.call"#;
        assert_eq!(redact(line), line);
    }

    #[test]
    fn device_keys_are_replaced_and_long_directory_names_are_not() {
        assert_eq!(
            redact(
                r#"curve25519_key="curve25519:Q5f4/TQw1P2p9tJA4Mu5vgyqoi0DZ2oTTbzzfBTbhnA" ed25519:AbCdEfGhIjKlMnOpQrStUvWx"#
            ),
            r#"curve25519_key="token1" token2"#
        );
        let path = "/opt/t3/worktrees/diddy-rs/t3-f99b5df1-953ef15478dbcb64-0123456789abcdef/x";
        assert_eq!(redact(path), path);
    }

    #[test]
    fn host_names_on_their_own_are_servers() {
        assert_eq!(
            redact("homeserver is matrix.example.org, not Matrix.Example.ORG:443"),
            "homeserver is server1, not server1"
        );
        assert_eq!(
            redact(r#"Domain("a.example.com") and Domain("b.example.com")"#),
            r#"Domain("server1") and Domain("server2")"#
        );
    }

    #[test]
    fn the_user_name_in_a_profile_path_goes() {
        assert_eq!(
            redact("data=/home/anton/.local/share/diddy and /Users/Anton Smith/x"),
            "data=/home/user/.local/share/diddy and /Users/user Smith/x"
        );
        assert_eq!(
            redact(r"C:\Users\anton\AppData\Local\Diddy and C:\\Users\\anton\\x"),
            r"C:\Users\user\AppData\Local\Diddy and C:\\Users\\user\\x"
        );
    }

    #[test]
    fn a_real_log_line_loses_everything_that_identifies() {
        let line = r#"2026-12-11T11:04:05.262022Z ERROR send{config=RequestConfig { timeout: Some(30s) } request_id="REQ-0" method=GET uri="https://matrix.example.org/_matrix/client/v3/rooms/!AbCdEfGhIjKlMnOpQr:matrix.example.org/messages?from=t1" status=403 response_size="61B"}: matrix_sdk::http_client: Error while sending request: Api(Server(MatrixError(Error { status_code: 403, body: Standard(StandardErrorBody { kind: Forbidden, message: "@alice:matrix.example.org is not in the room" }) })))"#;
        let out = redact(line);
        assert_eq!(
            out,
            r#"2026-12-11T11:04:05.262022Z ERROR send{config=RequestConfig { timeout: Some(30s) } request_id="REQ-0" method=GET uri="https://server1/_matrix/client/v3/rooms/…" status=403 response_size="61B"}: matrix_sdk::http_client: Error while sending request: Api(Server(MatrixError(Error { status_code: 403, body: Standard(StandardErrorBody { kind: Forbidden, message: "@user1 is not in the room" }) })))"#
        );
        for leaked in ["example.org", "alice", "AbCdEf", "t1"] {
            assert!(!out.contains(leaked), "{leaked}");
        }
    }

    /// As the SDK wrote it into logs that may still be around.
    #[test]
    fn a_challenge_loses_its_session_and_the_address_that_approves_it() {
        let line = r#"AuthResponse(UiaaInfo { params: Some(RawValue({"m.oauth": {"url": "https://account.example.org/account/?action=org.matrix.cross_signing_reset"}})), session: Some("oFIJVvtEOCKmRUTYKTYIIPHL"), auth_error: None })"#;
        let out = redact(line);
        assert_eq!(
            out,
            r#"AuthResponse(UiaaInfo { params: Some(RawValue({"m.oauth": {"url": "https://server1/…"}})), session: Some("token1"), auth_error: None })"#
        );
        assert_eq!(redact(&out), out);
        assert_eq!(
            redact(r#"{"session":"dummy"} {\"session\":\"dummy\"} session="other""#),
            r#"{"session":"token1"} {\"session\":\"token1\"} session="token2""#
        );
        assert_eq!(redact("the session: expired"), "the session: expired");
    }

    #[test]
    fn redacting_twice_changes_nothing_more() {
        let once = redact(
            "@a:x.org in !r:x.org via https://x.org/_matrix/client/v3/sync from 1.2.3.4 token=abc mail a@b.org",
        );
        assert_eq!(redact(&once), once);
    }

    #[test]
    fn ordinary_text_stays_as_it_is() {
        for line in [
            "INFO diddy::logging: ---- Diddy started ---- version=\"0.1.0\" os=\"linux\" arch=\"x86_64\"",
            "INFO gpui_renderer_wgpu::wgpu_context: Selected GPU adapter: \"llvmpipe (LLVM 20.1.2, 256 bits)\" (Vulkan)",
            "ERROR gpui_platform_linux::linux::x11::client: Found no xinput mouse pointers.",
            "mentions @room and C# and 50% done! e.g. this",
        ] {
            assert_eq!(redact(line), line);
        }
    }

    #[test]
    fn numbers_continue_over_the_files_of_one_report() {
        let files = [
            LogText {
                name: "app.log.old".into(),
                text: "@a:x.org and @b:x.org\n".into(),
            },
            LogText {
                name: "app.log".into(),
                text: "@b:x.org and @c:x.org\nno newline".into(),
            },
        ];
        let report = build_report(&files, true);
        assert!(
            report
                .text
                .contains("===== app.log.old (1 lines) =====\n@user1 and @user2\n")
        );
        assert!(
            report
                .text
                .contains("===== app.log (2 lines) =====\n@user2 and @user3\nno newline\n")
        );
        assert!(report.text.contains("replaced by placeholders"));
        assert!(!report.text.contains("x.org"));
        assert_eq!(report.lines, report.text.lines().count());
    }

    #[test]
    fn without_redaction_the_logs_stay_and_the_header_says_so() {
        let files = [LogText {
            name: "app.log".into(),
            text: "@a:x.org\n".into(),
        }];
        let report = build_report(&files, false);
        assert!(report.text.contains("NOT removed"));
        assert!(report.text.contains("@a:x.org"));
        let empty = build_report(&[], true);
        assert!(empty.text.contains("no log files"));
    }

    #[test]
    fn the_tail_starts_at_a_line_and_a_character() {
        assert_eq!(tail("one\ntwo\nthree\n", 100), "one\ntwo\nthree\n");
        assert_eq!(tail("one\ntwo\nthree\n", 9), "three\n");
        assert_eq!(tail("aaaaaaaaaa", 4), "aaaa");
        // Never cuts a character in two.
        assert_eq!(tail("ééééé\nx\n", 5), "x\n");
        assert_eq!(tail("éééé", 3), "é");
    }
}
