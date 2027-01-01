//! Pure rules of the server: kept free of I/O so they can be unit-tested.

/// How a file goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Brotli,
    Identity,
}

/// The encoding for a body held with (`has_brotli`) or without a Brotli copy, `None` if the
/// client takes neither. Brotli wins a tie and over an identity the header does not name; without
/// an `Accept-Encoding` header the body goes out unencoded.
pub fn pick_encoding<'a>(
    accept_encoding: impl IntoIterator<Item = &'a str>,
    has_brotli: bool,
) -> Option<Encoding> {
    let mut brotli = None;
    let mut identity = None;
    let mut any = None;
    for part in accept_encoding
        .into_iter()
        .flat_map(|value| value.split(','))
    {
        let mut params = part.split(';');
        let name = params.next().unwrap_or_default().trim();
        let weight = params
            .map(str::trim)
            .find_map(|param| param.strip_prefix("q=").or(param.strip_prefix("Q=")))
            .map_or(1.0, |value| value.trim().parse::<f32>().unwrap_or(0.0));
        // A repeated name counts with its last weight.
        if name.eq_ignore_ascii_case("br") {
            brotli = Some(weight);
        } else if name.eq_ignore_ascii_case("identity") {
            identity = Some(weight);
        } else if name == "*" {
            any = Some(weight);
        }
    }
    let brotli = brotli.or(any).filter(|weight| has_brotli && *weight > 0.0);
    match identity {
        Some(weight) if weight > brotli.unwrap_or(0.0) => Some(Encoding::Identity),
        _ if brotli.is_some() => Some(Encoding::Brotli),
        // Unnamed, identity is what is left unless `*` excludes it.
        None if any.is_none_or(|weight| weight > 0.0) => Some(Encoding::Identity),
        _ => None,
    }
}

/// The `Content-Type` for a file name.
pub fn content_type(name: &str) -> &'static str {
    match extension(name).as_str() {
        "html" => "text/html; charset=utf-8",
        // Browsers refuse a module script with any other type.
        "js" => "text/javascript; charset=utf-8",
        // `WebAssembly.instantiateStreaming` insists on exactly this.
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

/// Whether compressing a file of this name is worth it. PNG and WOFF2 are compressed already.
pub fn compressible(name: &str) -> bool {
    matches!(
        extension(name).as_str(),
        "html" | "js" | "wasm" | "css" | "json" | "svg" | "ico" | "ttf" | "txt" | "webmanifest"
    )
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

/// The name of the file that `name` holds compressed, `None` for one that is no `.br` file.
pub fn compressed_name(name: &str) -> Option<&str> {
    name.strip_suffix(".br").filter(|name| !name.is_empty())
}

/// The key under which a request path is looked up. The files are a map in memory, so a path
/// with dot segments or the like finds nothing instead of leading anywhere. `None` for a broken
/// escape or bytes that are not UTF-8.
pub fn lookup_key(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(out).ok()?;
    Some(if path == "/" {
        "/index.html".to_owned()
    } else {
        path
    })
}

/// The entity tag of a file: a hash of the bytes held (64-bit FNV-1a, stable across builds, so a
/// restarted or rebuilt container keeps what browsers hold) and whether it goes out as Brotli.
pub fn etag(held: &[u8], brotli: bool) -> String {
    let hash = held.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    if brotli {
        format!("\"{hash:016x}-br\"")
    } else {
        format!("\"{hash:016x}\"")
    }
}

/// Whether `If-None-Match` names `etag`. Compared weakly (RFC 9110, 13.1.2): proxies that
/// compress on their own turn a tag into a weak one.
pub fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    if_none_match.split(',').map(str::trim).any(|candidate| {
        candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
    })
}

/// Checks `DIDDY_HOMESERVER`: a server name (`example.org`, `localhost:8008`) or an `http(s)`
/// URL. Empty means none is preset.
pub fn homeserver(value: &str) -> Result<Option<String>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let authority = match value.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let plain = |c: char| !c.is_whitespace() && !c.is_control() && !"?#\\".contains(c);
            path.chars().all(plain).then_some(authority)
        }
        Some(_) => None,
        None => Some(value),
    };
    if authority.is_some_and(is_host_and_port) {
        Ok(Some(value.to_owned()))
    } else {
        Err(format!(
            "{value:?} is neither a server name such as example.org nor an http(s) URL"
        ))
    }
}

/// `host` or `host:port`, the host a DNS name, an IPv4 address or an IPv6 one in brackets.
fn is_host_and_port(authority: &str) -> bool {
    let (host_ok, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((address, after)) = rest.split_once(']') else {
            return false;
        };
        let port = match after.strip_prefix(':') {
            Some(port) => Some(port),
            None if after.is_empty() => None,
            None => return false,
        };
        (address.parse::<std::net::Ipv6Addr>().is_ok(), port)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        let label = |label: &str| {
            !label.is_empty()
                && label
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        };
        // A final dot names the DNS root.
        let name = host.strip_suffix('.').unwrap_or(host);
        (name.split('.').all(label), port)
    };
    host_ok
        && port.is_none_or(|port| {
            port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p > 0)
        })
}

/// Sent with every response.
pub const SECURITY_HEADERS: &[(&str, &str)] = &[
    // Homeservers can be anywhere, hence `connect-src`.
    (
        "content-security-policy",
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' \
         'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self' https: \
         http: wss:; worker-src 'self'; frame-src 'self' https://www.youtube-nocookie.com/embed/ https://www.tiktok.com/player/v1/; media-src 'self' blob:; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("cross-origin-opener-policy", "same-origin"),
    (
        "permissions-policy",
        "camera=(self), microphone=(self), display-capture=(self), geolocation=()",
    ),
];

/// Only the isolated plugin bootstrap may run the document supplied by a
/// bundled component. No same-origin access, external scripts or fetch.
pub const PLUGIN_HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'; form-action 'none'; base-uri 'none'",
    ),
    (
        "permissions-policy",
        "camera=(), microphone=(), display-capture=(), geolocation=()",
    ),
    ("referrer-policy", "strict-origin"),
    ("x-content-type-options", "nosniff"),
];

/// The bundled Watch together player only executes static application code.
pub const PLAYER_HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; frame-src https://www.youtube-nocookie.com; frame-ancestors 'self'; form-action 'none'; base-uri 'none'",
    ),
    (
        "permissions-policy",
        "camera=(), microphone=(), display-capture=(), geolocation=()",
    ),
    ("referrer-policy", "strict-origin"),
    ("x-content-type-options", "nosniff"),
];

/// Whether a raw HTTP/1.x response has status 200 (the health check reads one by hand).
pub fn is_ok_response(response: &[u8]) -> bool {
    let status_line = response.split(|b| *b == b'\n').next().unwrap_or_default();
    let mut parts = status_line.split(|b| *b == b' ');
    matches!(parts.next(), Some(b"HTTP/1.1" | b"HTTP/1.0")) && parts.next() == Some(b"200")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brotli_goes_only_to_those_who_take_it() {
        for (header, brotli) in [
            (None, false),
            (Some(""), false),
            (Some("gzip, deflate, br"), true),
            (Some("gzip"), false),
            (Some("br;q=0.5, gzip"), true),
            (Some("br;q=0, gzip"), false),
            (Some("*"), true),
            (Some("*, br;q=0"), false),
            (Some("*;q=0, br"), true),
            (Some("BR ; Q=1"), true),
            (Some("br;q=abc, gzip"), false),
            (Some("br;q=NaN"), false),
            (Some("br, br;q=0"), false),
        ] {
            let expected = if brotli {
                Encoding::Brotli
            } else {
                Encoding::Identity
            };
            assert_eq!(pick_encoding(header, true), Some(expected), "{header:?}");
        }
    }

    #[test]
    fn identity_goes_by_its_own_weight() {
        use Encoding::{Brotli, Identity};
        // With a Brotli copy, then without one.
        for (header, copy, none) in [
            ("gzip, br", Some(Brotli), Some(Identity)),
            ("br;q=0", Some(Identity), Some(Identity)),
            ("identity, br;q=0.2", Some(Identity), Some(Identity)),
            ("identity, br", Some(Brotli), Some(Identity)),
            ("identity;q=0.5, br", Some(Brotli), Some(Identity)),
            ("identity;q=0, br", Some(Brotli), None),
            ("Identity;Q=0, br", Some(Brotli), None),
            ("identity;q=0", None, None),
            ("identity;q=0, br;q=0", None, None),
            ("identity;q=0, *", Some(Brotli), None),
            ("*;q=0", None, None),
            ("*;q=0, br", Some(Brotli), None),
            ("*;q=0, identity;q=0.2", Some(Identity), Some(Identity)),
            ("identity, identity;q=0", None, None),
        ] {
            assert_eq!(pick_encoding([header], true), copy, "{header}");
            assert_eq!(pick_encoding([header], false), none, "{header}");
        }
        assert_eq!(pick_encoding(None, false), Some(Identity));
    }

    #[test]
    fn types_go_by_name() {
        for (name, kind, compress) in [
            ("index.html", "text/html; charset=utf-8", true),
            ("diddy.js", "text/javascript; charset=utf-8", true),
            ("diddy_bg.WASM", "application/wasm", true),
            ("a.css", "text/css; charset=utf-8", true),
            ("config.json", "application/json", true),
            ("a.svg", "image/svg+xml", true),
            ("a.png", "image/png", false),
            ("favicon.ico", "image/x-icon", true),
            ("a.ttf", "font/ttf", true),
            ("a.woff2", "font/woff2", false),
            ("LICENSE.txt", "text/plain; charset=utf-8", true),
            ("app.webmanifest", "application/manifest+json", true),
            ("LICENSE", "application/octet-stream", false),
        ] {
            assert_eq!(content_type(name), kind, "{name}");
            assert_eq!(compressible(name), compress, "{name}");
        }
        assert_eq!(compressed_name("a.wasm.br"), Some("a.wasm"));
        for plain in ["a.wasm", "br", ".br"] {
            assert_eq!(compressed_name(plain), None, "{plain}");
        }
    }

    #[test]
    fn looks_up_paths_as_written() {
        assert_eq!(lookup_key("/").as_deref(), Some("/index.html"));
        assert_eq!(lookup_key("/diddy.js").as_deref(), Some("/diddy.js"));
        assert_eq!(lookup_key("/a%20b%2Ejs").as_deref(), Some("/a b.js"));
        // Stays a name no file has.
        assert_eq!(lookup_key("/%2e%2e/x").as_deref(), Some("/../x"));
        for broken in ["/%", "/%2", "/%zz", "/%+1", "/%ff"] {
            assert_eq!(lookup_key(broken), None, "{broken}");
        }
    }

    #[test]
    fn entity_tags_tell_content_and_encoding_apart() {
        let tag = etag(b"a", false);
        assert_eq!(tag, etag(b"a", false));
        assert_ne!(tag, etag(b"b", false));
        assert_ne!(tag, etag(b"a", true));
        assert!(etag_matches(&tag, &tag));
        assert!(etag_matches(&format!("\"x\", W/{tag}"), &tag));
        assert!(etag_matches("*", &tag));
        assert!(!etag_matches("\"x\"", &tag));
        assert!(!etag_matches("", &tag));
    }

    #[test]
    fn accepts_server_names_and_urls() {
        for value in [
            "example.org",
            "matrix.example.org:8448",
            "localhost:8008",
            "192.0.2.1",
            "[2001:db8::1]:8448",
            "https://example.org",
            "http://localhost:8008/",
            "HTTPS://example.org/matrix",
            "https://[::1]",
        ] {
            assert_eq!(homeserver(value), Ok(Some(value.to_owned())), "{value}");
        }
        assert_eq!(
            homeserver("  example.org\n"),
            Ok(Some("example.org".to_owned()))
        );
        assert_eq!(homeserver(""), Ok(None));
        assert_eq!(homeserver("  "), Ok(None));
    }

    #[test]
    fn refuses_what_is_no_homeserver() {
        for value in [
            "ftp://example.org",
            "https://",
            "https:///path",
            "example.org/path",
            "exa mple.org",
            "example..org",
            "example.org:",
            "example.org:0",
            "example.org:70000",
            "example.org:+80",
            "@user:example.org",
            "https://user@example.org",
            "https://example.org?a=1",
            "https://example.org/a b",
            "[example.org]",
            "[::1",
            "[::1]8448",
            "::1",
        ] {
            assert!(homeserver(value).is_err(), "{value}");
        }
    }

    #[test]
    fn reads_the_status_of_the_health_check() {
        assert!(is_ok_response(b"HTTP/1.1 200 OK\r\n\r\nok\n"));
        assert!(!is_ok_response(b"HTTP/1.1 404 Not Found\r\n\r\n200"));
        assert!(!is_ok_response(b""));
    }
}
