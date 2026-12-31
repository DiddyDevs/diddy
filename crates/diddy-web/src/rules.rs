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

    fn token(self) -> &'static str {
        self.header().unwrap_or("identity")
    }
}

/// Picks the best encoding the client accepts among those we have, preferring Brotli on a tie.
/// Honours `q=0`; without an `Accept-Encoding` header the body goes out unencoded.
pub fn pick_encoding(accept_encoding: Option<&str>, available: &[Encoding]) -> Option<Encoding> {
    let Some(accept_encoding) = accept_encoding else {
        return Some(Encoding::Identity);
    };
    let mut weights: Vec<(String, f32)> = Vec::new();
    for part in accept_encoding.split(',') {
        let mut params = part.split(';');
        let name = params
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let weight = weight(params);
        // A repeated name counts with its last weight.
        weights.retain(|(known, _)| *known != name);
        weights.push((name, weight));
    }
    let weight_of = |name: &str| {
        weights
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, weight)| *weight)
    };
    let wildcard = weight_of("*");
    let mut best = None;
    let mut best_score = 0.0;
    for encoding in [Encoding::Brotli, Encoding::Gzip] {
        let score = weight_of(encoding.token()).or(wildcard).unwrap_or(0.0);
        if available.contains(&encoding) && score > best_score {
            best = Some(encoding);
            best_score = score;
        }
    }
    // Implicit identity is a fallback unless *;q=0 excludes it.
    match weight_of("identity") {
        Some(q) if q > best_score => Some(Encoding::Identity),
        None if wildcard != Some(0.0) => best.or(Some(Encoding::Identity)),
        _ => best,
    }
}

/// A language the pages exist in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    German,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::German];

    /// The language tag; also the first segment of the paths that ask for this language.
    pub fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::German => "de",
        }
    }
}

/// The language for a visitor: of those we have, the one the browser likes best (the first of
/// equals), whichever region it names. English when it asks for none of them.
pub fn pick_language(accept_language: Option<&str>) -> Language {
    let mut best = (Language::English, 0.0);
    for part in accept_language.unwrap_or_default().split(',') {
        let mut params = part.split(';');
        let range = params.next().unwrap_or_default().trim();
        let primary = range.split('-').next().unwrap_or_default();
        let Some(language) = Language::ALL
            .into_iter()
            .find(|language| language.tag().eq_ignore_ascii_case(primary))
        else {
            continue;
        };
        let weight = weight(params);
        if weight > best.1 {
            best = (language, weight);
        }
    }
    best.0
}

/// Splits a normalised path into the language it asks for (`/de/download`) and the route
/// without it. Without one the browser decides.
pub fn split_language(path: &str) -> (Option<Language>, String) {
    for language in Language::ALL {
        if let Some(rest) = path
            .strip_prefix('/')
            .and_then(|path| path.strip_prefix(language.tag()))
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return (Some(language), page_route(rest));
        }
    }
    (None, path.to_owned())
}

/// The `q` among the parameters of an `Accept-…` entry: 1 without one, 0 for a broken one.
fn weight<'a>(params: impl Iterator<Item = &'a str>) -> f32 {
    params
        .map(str::trim)
        .find_map(|param| {
            let (name, value) = param.split_once('=')?;
            name.eq_ignore_ascii_case("q").then_some(value)
        })
        .map_or(1.0, |value| {
            value
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|q| q.is_finite())
                .unwrap_or(0.0)
        })
}

/// Files under `/assets/` carry a content hash in their name and never change; everything else
/// must be revalidated.
pub fn cache_control(path: &str) -> &'static str {
    if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=0, must-revalidate"
    }
}

/// Normalises a request path to a lookup key. Returns `None` for anything that is not a plain
/// absolute path (bad escapes, invalid UTF-8, NUL, backslashes, dot segments), so it can never
/// address anything but the routes and files the server knows. Pages are keyed by their route
/// (`/`, `/download`), whichever spelling of it was asked for.
pub fn normalise_path(raw: &str) -> Option<String> {
    let path = percent_decode(raw)?;
    if !path.starts_with('/') || path.contains('\0') || path.contains('\\') {
        return None;
    }
    if path
        .split('/')
        .any(|segment| segment == "." || segment == "..")
    {
        return None;
    }
    let mut collapsed = String::with_capacity(path.len());
    for c in path.chars() {
        if !(c == '/' && collapsed.ends_with('/')) {
            collapsed.push(c);
        }
    }
    Some(page_route(&collapsed))
}

/// The one spelling of a page's path; any other path stays as it is.
fn page_route(path: &str) -> String {
    match path {
        "" | "/index.html" => "/",
        "/download/" | "/download/index.html" => "/download",
        _ => path,
    }
    .to_owned()
}

/// Decodes `%XX` escapes. `None` for a broken escape or bytes that are not UTF-8.
fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The `Content-Type` for a file name.
pub fn content_type(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "json" => "application/json; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// Whether compressing a file of this type is worth it. Images and fonts are compressed already.
pub fn compressible(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || content_type.starts_with("image/svg+xml")
        || content_type.starts_with("application/json")
}

/// Sent with every response. The site has no JavaScript at all, so scripts are refused outright.
pub const SECURITY_HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "default-src 'none'; script-src 'none'; style-src 'self'; img-src 'self'; font-src 'self'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
    ("x-frame-options", "DENY"),
    (
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), interest-cohort=()",
    ),
    ("cross-origin-opener-policy", "same-origin"),
    // TLS ends in front of this server; browsers ignore the header on plain
    // HTTP and keep to HTTPS for a year once they saw it there. Subdomains
    // are not included: they are not served from here.
    ("strict-transport-security", "max-age=31536000"),
];

/// The name under which an asset is served: its content hash goes before the extension
/// (`style.css` → `style.0123456789abcdef.css`), so it can be cached forever.
pub fn hashed_name(name: &str, content: &[u8]) -> String {
    let hash = fnv1a(content);
    match name.rsplit_once('.') {
        Some((stem, extension)) => format!("{stem}.{hash:016x}.{extension}"),
        None => format!("{name}.{hash:016x}"),
    }
}

/// 64-bit FNV-1a: stable across Rust versions and platforms, unlike `DefaultHasher`.
fn fnv1a(content: &[u8]) -> u64 {
    content.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A package size as the download page shows it: megabytes (10⁶ bytes) with one decimal.
pub fn megabytes(bytes: u64, language: Language) -> String {
    // Lossy only beyond 2^53 bytes.
    #[allow(clippy::cast_precision_loss)]
    let megabytes = bytes as f64 / 1_000_000.0;
    let text = format!("{megabytes:.1} MB");
    match language {
        Language::English => text,
        Language::German => text.replace('.', ","),
    }
}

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
        assert_eq!(
            pick_encoding(Some("gzip, deflate, br"), BOTH),
            Some(Encoding::Brotli)
        );
        assert_eq!(pick_encoding(Some("gzip"), BOTH), Some(Encoding::Gzip));
        assert_eq!(
            pick_encoding(Some("br;q=0.5, gzip"), BOTH),
            Some(Encoding::Gzip)
        );
        assert_eq!(
            pick_encoding(Some("br;q=0, gzip;q=0"), BOTH),
            Some(Encoding::Identity)
        );
        assert_eq!(pick_encoding(Some("*"), BOTH), Some(Encoding::Brotli));
        assert_eq!(pick_encoding(Some("*, br;q=0"), BOTH), Some(Encoding::Gzip));
        assert_eq!(
            pick_encoding(Some("BR ; Q=1"), BOTH),
            Some(Encoding::Brotli)
        );
        assert_eq!(
            pick_encoding(Some("br;q=abc, gzip"), BOTH),
            Some(Encoding::Gzip)
        );
        assert_eq!(
            pick_encoding(Some("br;Q=0, gzip"), BOTH),
            Some(Encoding::Gzip)
        );
        assert_eq!(
            pick_encoding(Some("Br ; Q=0.4, GZip;q=0.6"), BOTH),
            Some(Encoding::Gzip)
        );
        assert_eq!(
            pick_encoding(Some("br;Q=oops"), BOTH),
            Some(Encoding::Identity)
        );
    }

    #[test]
    fn only_offers_what_exists() {
        assert_eq!(
            pick_encoding(Some("br, gzip"), &[Encoding::Gzip]),
            Some(Encoding::Gzip)
        );
        assert_eq!(
            pick_encoding(Some("br, gzip"), &[]),
            Some(Encoding::Identity)
        );
        assert_eq!(pick_encoding(None, BOTH), Some(Encoding::Identity));
        assert_eq!(pick_encoding(Some(""), BOTH), Some(Encoding::Identity));
    }

    #[test]
    fn identity_competes_only_when_explicit() {
        assert_eq!(
            pick_encoding(Some("br;q=0.2"), BOTH),
            Some(Encoding::Brotli)
        );
        assert_eq!(
            pick_encoding(Some("identity, br;q=0.2, gzip;q=0.5"), BOTH),
            Some(Encoding::Identity)
        );
        assert_eq!(
            pick_encoding(Some("identity, gzip"), BOTH),
            Some(Encoding::Gzip)
        );
        assert_eq!(
            pick_encoding(Some("identity;q=0, br;q=0, gzip;q=0"), BOTH),
            None
        );
        assert_eq!(
            pick_encoding(Some("identity;Q=0, br"), &[Encoding::Gzip]),
            None
        );
        assert_eq!(pick_encoding(Some("*;q=0"), BOTH), None);
        assert_eq!(
            pick_encoding(Some("*;q=0, identity;q=0.2"), BOTH),
            Some(Encoding::Identity)
        );
        assert_eq!(
            pick_encoding(Some("*;q=0, gzip"), BOTH),
            Some(Encoding::Gzip)
        );
    }

    #[test]
    fn the_browser_picks_the_language() {
        for (header, language) in [
            (None, Language::English),
            (Some(""), Language::English),
            (Some("*"), Language::English),
            (Some("fr-FR,fr;q=0.9"), Language::English),
            (Some("de"), Language::German),
            (Some("de-AT,de;q=0.9,en;q=0.8"), Language::German),
            (Some("DE-ch"), Language::German),
            (Some("en-US,en;q=0.9,de;q=0.8"), Language::English),
            (Some("en;q=0.5, de;q=0.7"), Language::German),
            // The one it has comes before English, which it never asked for.
            (Some("fr, de;q=0.3"), Language::German),
            (Some("de;q=0, en;q=0.1"), Language::English),
            (Some("de;Q=0, en"), Language::English),
            (Some("De-AT ; Q=0.4, EN;q=0.6"), Language::English),
            (Some("de;Q=oops"), Language::English),
            (Some("de;q=0"), Language::English),
            (Some("de;q=oops, en;q=0.1"), Language::English),
            // Lower Sorbian and Dutch-like tags are not German.
            (Some("dsb, den"), Language::English),
        ] {
            assert_eq!(pick_language(header), language, "{header:?}");
        }
    }

    #[test]
    fn a_path_can_ask_for_a_language() {
        for (path, language, route) in [
            ("/", None, "/"),
            ("/download", None, "/download"),
            ("/de", Some(Language::German), "/"),
            ("/de/", Some(Language::German), "/"),
            ("/de/index.html", Some(Language::German), "/"),
            ("/en/download/", Some(Language::English), "/download"),
            ("/de/nothing", Some(Language::German), "/nothing"),
            ("/demo", None, "/demo"),
            ("/download/de", None, "/download/de"),
        ] {
            assert_eq!(split_language(path), (language, route.to_owned()), "{path}");
        }
    }

    #[test]
    fn hashed_assets_are_immutable() {
        assert_eq!(
            cache_control("/assets/style.0123.css"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("/"), "public, max-age=0, must-revalidate");
        assert_eq!(
            cache_control("/favicon.svg"),
            "public, max-age=0, must-revalidate"
        );
    }

    #[test]
    fn normalises_paths() {
        assert_eq!(normalise_path("/").as_deref(), Some("/"));
        assert_eq!(normalise_path("/index.html").as_deref(), Some("/"));
        assert_eq!(normalise_path("/download").as_deref(), Some("/download"));
        assert_eq!(normalise_path("/download/").as_deref(), Some("/download"));
        assert_eq!(
            normalise_path("//download/index.html").as_deref(),
            Some("/download")
        );
        assert_eq!(
            normalise_path("/fav%69con.svg").as_deref(),
            Some("/favicon.svg")
        );
        assert_eq!(
            normalise_path("//assets///a.css").as_deref(),
            Some("/assets/a.css")
        );
    }

    #[test]
    fn refuses_anything_that_could_escape() {
        for path in [
            "/../etc/passwd",
            "/assets/%2e%2e/x",
            "/a/./b",
            "/a%5cb",
            "/a\\b",
            "/a%00b",
            "/%zz",
            "/%e",
            "/%ff",
            "relative",
        ] {
            assert_eq!(normalise_path(path), None, "{path}");
        }
    }

    #[test]
    fn types_and_compression() {
        assert_eq!(
            content_type("/assets/style.1.css"),
            "text/css; charset=utf-8"
        );
        assert_eq!(content_type("/OG.PNG"), "image/png");
        assert_eq!(content_type("/licenses.txt"), "text/plain; charset=utf-8");
        assert_eq!(content_type("/unknown"), "application/octet-stream");
        assert!(compressible(content_type("/favicon.svg")));
        assert!(compressible(content_type("/index.html")));
        assert!(!compressible(content_type("/a.woff2")));
        assert!(!compressible(content_type("/a.webp")));
    }

    #[test]
    fn asset_names_carry_the_content_hash() {
        let a = hashed_name("style.css", b"body{}");
        let b = hashed_name("style.css", b"body{ }");
        assert!(
            a.starts_with("style.") && a.ends_with(".css") && a.len() == "style..css".len() + 16
        );
        assert_ne!(a, b);
        assert_eq!(a, hashed_name("style.css", b"body{}"));
        // Reference value of 64-bit FNV-1a.
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn health_check_reads_the_status_line() {
        assert!(is_ok_response(
            b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nok\n"
        ));
        assert!(!is_ok_response(b"HTTP/1.1 404 Not Found\r\n\r\n"));
        assert!(!is_ok_response(b"HTTP/1.1 2000 OK\r\n"));
        assert!(!is_ok_response(b"ok 200"));
        assert!(!is_ok_response(b""));
    }

    #[test]
    fn sizes_in_megabytes() {
        assert_eq!(megabytes(98_765_432, Language::English), "98.8 MB");
        assert_eq!(megabytes(98_765_432, Language::German), "98,8 MB");
        assert_eq!(megabytes(1_000_000, Language::English), "1.0 MB");
        assert_eq!(megabytes(0, Language::English), "0.0 MB");
    }
}
