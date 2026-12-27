//! Pure rules of the server: kept free of I/O so they can be unit-tested.

/// A body encoding the server can send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Brotli,
    Gzip,
    Identity,
}

impl Encoding {
    /// The `Content-Encoding` value, `None` for an unencoded body.
    pub fn header(self) -> Option<&'static str> {
        match self {
            Self::Brotli => Some("br"),
            Self::Gzip => Some("gzip"),
            Self::Identity => None,
        }
    }

    /// What the file holding this encoding adds to the name of the original.
    pub fn suffix(self) -> Option<&'static str> {
        match self {
            Self::Brotli => Some(".br"),
            Self::Gzip => Some(".gz"),
            Self::Identity => None,
        }
    }
}

/// Picks the best encoding the client accepts among those we have, preferring Brotli on a tie.
/// Honours `q=0`; without an `Accept-Encoding` header the body goes out unencoded.
pub fn pick_encoding(accept_encoding: Option<&str>, available: &[Encoding]) -> Encoding {
    let weights: Vec<(&str, f32)> = accept_encoding
        .unwrap_or_default()
        .split(',')
        .map(|part| {
            let mut params = part.split(';');
            let name = params.next().unwrap_or_default().trim();
            let weight = params
                .map(str::trim)
                .find_map(|param| param.strip_prefix("q=").or(param.strip_prefix("Q=")))
                .map_or(1.0, |value| {
                    value
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|q| q.is_finite())
                        .unwrap_or(0.0)
                });
            (name, weight)
        })
        .collect();
    // A repeated name counts with its last weight.
    let weight_of = |name: &str| {
        weights
            .iter()
            .rev()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|&(_, weight)| weight)
    };

    let mut best = (Encoding::Identity, 0.0);
    for encoding in [Encoding::Brotli, Encoding::Gzip] {
        let Some(token) = encoding.header() else {
            continue;
        };
        let weight = weight_of(token).or_else(|| weight_of("*")).unwrap_or(0.0);
        if available.contains(&encoding) && weight > best.1 {
            best = (encoding, weight);
        }
    }
    best.0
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

/// Whether a file only holds another one in an encoding, so it has no path of its own.
pub fn is_encoded_variant(name: &str) -> bool {
    matches!(extension(name).as_str(), "br" | "gz")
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

/// The entity tag of a body: a hash of its bytes (64-bit FNV-1a, stable across builds, so a
/// restarted or rebuilt container keeps what browsers hold) and the encoding.
pub fn etag(body: &[u8], encoding: Encoding) -> String {
    let hash = fnv1a(FNV_START, body);
    match encoding.header() {
        Some(encoding) => format!("\"{hash:016x}-{encoding}\""),
        None => format!("\"{hash:016x}\""),
    }
}

const FNV_START: u64 = 0xcbf2_9ce4_8422_2325;

/// Continues the 64-bit FNV-1a hash `hash` with `bytes`.
fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Names what all of `files` (name and content) hold together: another version as soon as one
/// byte of one file differs.
pub fn version<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_unstable();
    let hash = files.iter().fold(FNV_START, |hash, (name, body)| {
        // The length keeps the end of one file from passing for the start of the next.
        let hash = fnv1a(fnv1a(hash, name.as_bytes()), &[0]);
        fnv1a(fnv1a(hash, &body.len().to_be_bytes()), body)
    });
    format!("{hash:016x}")
}

/// Splits the key `/v/<version>/start.js` into the version and `/start.js`. Any other key has no
/// version.
pub fn split_version(key: &str) -> (Option<&str>, &str) {
    key.strip_prefix("/v/")
        .and_then(|rest| Some(rest.split_at(rest.find('/')?)))
        .map_or((None, key), |(version, key)| (Some(version), key))
}

/// Puts `v/<version>/` before every file the page names in an `href` or `src`. The scripts name
/// theirs relative to themselves and so follow. Relative, like the names in the page.
pub fn with_version(page: &str, version: &str, is_file: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(page.len() * 2);
    let mut rest = page;
    while let Some(value) = ["href=\"", "src=\""]
        .into_iter()
        .filter_map(|attribute| rest.find(attribute).map(|at| at + attribute.len()))
        .min()
    {
        let (before, after) = rest.split_at(value);
        out.push_str(before);
        if after.split_once('"').is_some_and(|(name, _)| is_file(name)) {
            out.push_str("v/");
            out.push_str(version);
            out.push('/');
        }
        rest = after;
    }
    out.push_str(rest);
    out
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
         http: wss:; worker-src 'self'; frame-src 'self'; media-src 'self' blob:; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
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

    const BOTH: &[Encoding] = &[Encoding::Brotli, Encoding::Gzip];

    #[test]
    fn prefers_brotli_and_honours_weights() {
        for (header, encoding) in [
            (None, Encoding::Identity),
            (Some(""), Encoding::Identity),
            (Some("gzip, deflate, br"), Encoding::Brotli),
            (Some("gzip"), Encoding::Gzip),
            (Some("br;q=0.5, gzip"), Encoding::Gzip),
            (Some("br;q=0, gzip;q=0"), Encoding::Identity),
            (Some("br;q=0, gzip"), Encoding::Gzip),
            (Some("*"), Encoding::Brotli),
            (Some("*, br;q=0"), Encoding::Gzip),
            (Some("BR ; Q=1"), Encoding::Brotli),
            (Some("br;q=abc, gzip"), Encoding::Gzip),
            (Some("br, br;q=0"), Encoding::Identity),
        ] {
            assert_eq!(pick_encoding(header, BOTH), encoding, "{header:?}");
        }
        assert_eq!(
            pick_encoding(Some("br, gzip"), &[Encoding::Gzip]),
            Encoding::Gzip
        );
        assert_eq!(pick_encoding(Some("br, gzip"), &[]), Encoding::Identity);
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
        assert!(is_encoded_variant("a.wasm.br"));
        assert!(is_encoded_variant("a.js.GZ"));
        assert!(!is_encoded_variant("br"));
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
        let tag = etag(b"a", Encoding::Identity);
        assert_eq!(tag, etag(b"a", Encoding::Identity));
        assert_ne!(tag, etag(b"b", Encoding::Identity));
        assert_ne!(tag, etag(b"a", Encoding::Brotli));
        assert_ne!(etag(b"a", Encoding::Brotli), etag(b"a", Encoding::Gzip));
        assert!(etag_matches(&tag, &tag));
        assert!(etag_matches(&format!("\"x\", W/{tag}"), &tag));
        assert!(etag_matches("*", &tag));
        assert!(!etag_matches("\"x\"", &tag));
        assert!(!etag_matches("", &tag));
    }

    #[test]
    fn a_version_changes_with_any_file_and_not_with_their_order() {
        let files: [(&str, &[u8]); 2] = [("/a.js", b"1"), ("/b.js", b"2")];
        let current = version(files);
        assert_eq!(current, version([files[1], files[0]]));
        let others: [&[(&str, &[u8])]; 5] = [
            &[],
            &files[..1],
            &[("/a.js", b"1"), ("/b.js", b"3")],
            &[("/a.js", b"1"), ("/c.js", b"2")],
            &[("/a.js", b"1/b.js2")],
        ];
        for other in others {
            assert_ne!(current, version(other.iter().copied()), "{other:?}");
        }
    }

    #[test]
    fn a_versioned_path_names_the_same_file() {
        for (key, version, file) in [
            ("/v/12ab/start.js", Some("12ab"), "/start.js"),
            ("/v/12ab/plugins/a/a.js", Some("12ab"), "/plugins/a/a.js"),
            ("/v/12ab/", Some("12ab"), "/"),
            ("/v/12ab", None, "/v/12ab"),
            ("/video.js", None, "/video.js"),
            ("/", None, "/"),
        ] {
            assert_eq!(split_version(key), (version, file), "{key}");
        }
    }

    #[test]
    fn only_files_in_the_page_get_a_version() {
        let page = r#"<link href="a.css"><a href="https://example.org/a.css">a.css</a>
            <a href="gone.css">x</a><img src="i/b.svg" alt=""><script src="c.js"></script><i src=""#;
        let is_file = |name: &str| ["a.css", "i/b.svg", "c.js"].contains(&name);
        assert_eq!(
            with_version(page, "7", is_file),
            r#"<link href="v/7/a.css"><a href="https://example.org/a.css">a.css</a>
            <a href="gone.css">x</a><img src="v/7/i/b.svg" alt=""><script src="v/7/c.js"></script><i src=""#
        );
        assert_eq!(with_version("", "7", is_file), "");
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
