#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use web_time::{Duration, Instant};

use anyhow::{Result, bail};
use matrix_sdk::Client;
use matrix_sdk::media::{MediaFormat, MediaRequestParameters};
use matrix_sdk::ruma::MilliSecondsSinceUnixEpoch;
use matrix_sdk::ruma::UInt;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::room::MediaSource;
use reqwest::Url;
#[cfg(not(target_family = "wasm"))]
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

mod social;
use social::Source;
pub use social::{Consent, Embeds, player_url};

use crate::media;
use crate::service::{Core, CoreFuture};
use crate::slots::{Order, Place, Slots};

/// Cards shown under one message at most; a message full of links must not
/// make the app (or the homeserver) fetch dozens of pages.
pub const MAX_CARDS_PER_MESSAGE: usize = 5;

/// Only the head of a page is needed for Open Graph.
const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_POST_BYTES: usize = 1024 * 1024;
const PAGE_TIMEOUT: Duration = Duration::from_secs(10);
const POST_TIMEOUT: Duration = Duration::from_secs(6);
/// Answers kept for the session so scrolling does not fetch again.
const MAX_KEPT: usize = 300;

/// Where a card's picture lives.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PreviewImage {
    /// On the homeserver (the answer of `preview_url`).
    Mxc(String),
    /// On the web, to be fetched by the app.
    Http(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkPreview {
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    pub image: Option<PreviewImage>,
    /// `theme-color` of the page as `#rgb`, `#rrggbb` or `#rrggbbaa`, the
    /// card's accent stripe.
    pub color: Option<String>,
    /// A link to a video page: the picture gets a play badge.
    pub video: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocialPostMedia {
    Photo { url: String, alt: String },
    Thumbnail { url: String, link: String },
    Video { url: String, poster: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocialPostContent {
    pub platform: &'static str,
    pub link: String,
    pub id: String,
    pub author: String,
    pub handle: String,
    pub text: String,
    pub media: Vec<SocialPostMedia>,
    /// The author's picture (on X's own picture host).
    pub avatar: Option<String>,
    pub verified: bool,
    /// Seconds since the Unix epoch.
    pub created: Option<i64>,
    pub replies: Option<u64>,
    pub reposts: Option<u64>,
    pub likes: Option<u64>,
    pub views: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocialPost {
    pub post: SocialPostContent,
    pub quote: Option<SocialPostContent>,
}

/// What shows under a message for one link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkCard {
    Page(LinkPreview),
    /// The link leads to a picture, not to a page.
    Picture(PreviewImage),
    SocialPost(Box<SocialPost>),
}

pub fn previews_enabled(encrypted: bool, url_preview: bool, url_preview_encrypted: bool) -> bool {
    if encrypted {
        url_preview_encrypted
    } else {
        url_preview
    }
}

/// The distinct http(s) links of a message body, in order of appearance, at
/// most [`MAX_CARDS_PER_MESSAGE`]. Links to `matrix.to` are mentions, not pages.
pub fn extract_urls(body: &str) -> Vec<String> {
    let lower = body.to_ascii_lowercase();
    let mut found: Vec<String> = Vec::new();
    let mut from = 0;
    // One pass: looking for each scheme from every link on is quadratic.
    for (start, _) in lower.match_indices("http") {
        let rest = &lower[start..];
        if start < from || !(rest.starts_with("http://") || rest.starts_with("https://")) {
            continue;
        }
        let end = body[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
            .map_or(body.len(), |i| start + i);
        from = end;
        let candidate = trim_link(&body[start..end]);
        // Parsing a very long host name is slow, and the text does not link it either.
        if candidate.len() > MAX_LINK_LEN {
            continue;
        }
        let Ok(url) = Url::parse(candidate) else {
            continue;
        };
        if url.host_str().is_none() || is_matrix_to(&url) {
            continue;
        }
        let text = candidate.to_owned();
        if !found.contains(&text) {
            found.push(text);
        }
        if found.len() == MAX_CARDS_PER_MESSAGE {
            break;
        }
    }
    found
}

/// The longest link that gets a card, as long as the longest the text links.
const MAX_LINK_LEN: usize = 2048;

/// Markdown and prose put brackets and punctuation around a link.
fn trim_link(mut link: &str) -> &str {
    // Counted once and kept up to date: recounting for every trimmed bracket
    // is quadratic.
    let opens = link.matches('(').count();
    let mut closes = link.matches(')').count();
    loop {
        link = link.trim_end_matches(['.', ',', ':', ';', '!', '?', ']', '[']);
        match link.strip_suffix(')') {
            // A bracket pair that belongs to the link stays.
            Some(rest) if opens < closes => {
                link = rest;
                closes -= 1;
            }
            _ => return link,
        }
    }
}

fn is_matrix_to(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("matrix.to"))
}

/// Whether the app may fetch this host by itself. A link in a chat must not
/// make the app talk to the user's own network (router, NAS, `localhost`).
pub fn is_public_host(host: &str) -> bool {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    if !host.contains('.') {
        return false;
    }
    const LOCAL: [&str; 7] = [
        ".local",
        ".lan",
        ".home",
        ".internal",
        ".intranet",
        ".corp",
        ".home.arpa",
    ];
    !LOCAL.iter().any(|suffix| host.ends_with(suffix))
}

/// Whether an IP address is globally routable, not local, private or
/// otherwise special. Both the literal check at URL parse time and DNS
/// results before connecting use this.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || a == 0
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        // IETF protocol assignments, the deprecated 6to4 relay, documentation,
        // benchmarking.
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    let first = segments[0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.to_ipv4_mapped().is_some()
        // IPv4-compatible addresses (deprecated, `::a.b.c.d`).
        || segments[..6].iter().all(|&segment| segment == 0)
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || (first & 0xffc0) == 0xfec0
        // Transition mechanisms that route to an embedded IPv4/IPv6 address.
        || (first == 0x2001 && segments[1] == 0x0000)
        || (first == 0x2001 && segments[1] == 0x0002)
        || first == 0x2002
        || (first == 0x0064 && segments[1] == 0xff9b)
        // Documentation, discard, benchmarking.
        || (first == 0x2001 && segments[1] == 0x0db8)
        || (first == 0x0100 && segments[1] == 0 && segments[2] == 0 && segments[3] == 0))
}

/// Accepts only a non-empty set of globally routable addresses, and clears
/// IPv6 scope identifiers so the kernel cannot bind a link-local interface.
fn checked_public_addrs(
    addrs: impl IntoIterator<Item = SocketAddr>,
) -> Result<Vec<SocketAddr>, String> {
    let addrs: Vec<_> = addrs
        .into_iter()
        .map(|addr| SocketAddr::new(addr.ip(), addr.port()))
        .collect();
    if addrs.is_empty() {
        return Err("host resolved to no address".to_owned());
    }
    if let Some(addr) = addrs.iter().find(|addr| !is_public_ip(addr.ip())) {
        return Err(format!(
            "host resolved to a non-public address {}",
            addr.ip()
        ));
    }
    Ok(addrs)
}

/// DNS resolver used by the preview client: resolve through the system
/// resolver, reject the whole answer if any address is non-public, and hand
/// reqwest only the checked addresses to connect to. DNS rebinding after the
/// check therefore cannot swap in a local address.
///
/// Through a proxy only the proxy's own name is looked up here, and it may be in the local
/// network. The proxy looks up the others, so their addresses are not checked then.
pub(crate) struct PublicDnsResolver;

#[cfg(not(target_family = "wasm"))]
impl Resolve for PublicDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let host_ref = host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim_end_matches('.');
            if diddy_proxy::is_proxy_host(host_ref) {
                let addrs: Vec<_> = tokio::net::lookup_host((host_ref, 0)).await?.collect();
                return Ok(Box::new(addrs.into_iter()) as Addrs);
            }
            if !is_public_host(host_ref) {
                return Err("refusing to resolve a non-public host".into());
            }
            let lookup_host = if let Ok(ip) = host_ref.parse::<IpAddr>() {
                vec![SocketAddr::new(ip, 0)]
            } else {
                let resolved = tokio::net::lookup_host(format!("{host_ref}:0"))
                    .await
                    .map_err(|err| Box::new(err) as Box<dyn std::error::Error + Send + Sync>)?;
                resolved.collect()
            };
            let addrs = checked_public_addrs(lookup_host).map_err(
                |message| -> Box<dyn std::error::Error + Send + Sync> { message.into() },
            )?;
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Whether the app may read this link by itself.
pub fn is_fetchable_link(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| allowed_url(&url))
}

fn allowed_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(is_public_host)
}

/// Short host for the card's top line when the page names no site:
/// `www.youtube.com` → `youtube.com`.
pub fn display_host(raw: &str) -> String {
    Url::parse(raw)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .map(|host| host.strip_prefix("www.").unwrap_or(&host).to_owned())
        .unwrap_or_else(|| raw.to_owned())
}

/// Links whose pages are videos, so the card shows a play badge on the picture.
pub fn is_video_link(raw: &str) -> bool {
    let Some(host) = Url::parse(raw)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
    else {
        return false;
    };
    let host = host.strip_prefix("www.").unwrap_or(&host);
    const VIDEO_HOSTS: [&str; 9] = [
        "youtube.com",
        "m.youtube.com",
        "music.youtube.com",
        "youtu.be",
        "vimeo.com",
        "dailymotion.com",
        "twitch.tv",
        "streamable.com",
        "tiktok.com",
    ];
    VIDEO_HOSTS.contains(&host)
}

const ENTITIES: [(&str, &str); 6] = [
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", " "),
];

/// Decodes the named entities that pages use in meta tags and numeric ones.
pub fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        // Not `find`: a page of nothing but `&` would be searched over and over.
        let decoded = after
            .bytes()
            .take(11)
            .position(|b| b == b';')
            .and_then(|end| decode_entity(&after[..end]).map(|c| (c, end)));
        match decoded {
            Some((text, end)) => {
                out.push_str(&text);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity(name: &str) -> Option<String> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code)
            .filter(|c| *c != '\0')
            .map(String::from);
    }
    ENTITIES
        .iter()
        .find(|(entity, _)| entity.eq_ignore_ascii_case(name))
        .map(|(_, text)| (*text).to_owned())
}

/// Entities decoded, whitespace collapsed, cut to `limit` characters.
fn clean(value: &str, limit: usize) -> Option<String> {
    let text = decode_entities(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= limit {
        return Some(text);
    }
    let mut cut: String = text.chars().take(limit).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    Some(cut)
}

/// Attribute names and values in source order. The tag starts with its name
/// (optionally preceded by `<`) and stops just before the closing `>`.
pub(crate) fn tag_attributes(tag: &str) -> impl Iterator<Item = (&str, &str)> {
    let space = |c: char| c.is_ascii_whitespace();
    let mut rest = tag.trim_start_matches(|c| !space(c) && c != '/');
    std::iter::from_fn(move || {
        rest = rest.trim_start_matches(|c| space(c) || c == '/');
        // Always consume the first character, even a stray '='.
        let first = rest.chars().next()?.len_utf8();
        let end = rest[first..]
            .find(|c| space(c) || matches!(c, '=' | '/'))
            .map_or(rest.len(), |i| first + i);
        let name = &rest[..end];
        rest = rest[end..].trim_ascii_start();
        let Some(after) = rest.strip_prefix('=') else {
            return Some((name, ""));
        };
        rest = after.trim_ascii_start();
        let value;
        if let Some(quote @ ('"' | '\'')) = rest.chars().next() {
            (value, rest) = rest[1..].split_once(quote).unwrap_or((&rest[1..], ""));
        } else {
            // A slash is part of an unquoted value, including at the end.
            (value, rest) = rest.split_at(rest.find(space).unwrap_or(rest.len()));
        }
        Some((name, value))
    })
}

/// The attributes of one tag, names lowercased; the first of a name wins.
fn attributes(tag: &str) -> HashMap<String, String> {
    let mut found = HashMap::new();
    for (name, value) in tag_attributes(tag) {
        found
            .entry(name.to_ascii_lowercase())
            .or_insert_with(|| value.to_owned());
    }
    found
}

/// The end of a tag that starts at `start`, honouring quoted `>`.
pub(crate) fn tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut before_value = false;
    for (offset, byte) in html.as_bytes()[start..].iter().enumerate() {
        match (quote, *byte) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') if before_value => {
                quote = Some(*byte);
                before_value = false;
            }
            (None, b'>') => return Some(start + offset),
            (None, b) if !b.is_ascii_whitespace() => before_value = b == b'=',
            _ => {}
        }
    }
    None
}

fn absolute_http(value: &str, base: &str) -> Option<String> {
    let base = Url::parse(base).ok()?;
    let url = base.join(decode_entities(value.trim()).as_str()).ok()?;
    (allowed_url(&url) && Source::of(&url) == Source::Web).then(|| url.to_string())
}

/// Whether `bytes` contain a complete `</head>` tag, ignoring ASCII case and
/// allowing whitespace before the closing angle bracket.
pub fn head_ended(bytes: &[u8]) -> bool {
    head_ended_since(bytes, 0)
}

/// Only inspect new closing brackets. The name and any intervening whitespace
/// may be in earlier chunks, so a fixed overlap between chunks is insufficient.
fn head_ended_since(bytes: &[u8], from: usize) -> bool {
    bytes[from..].iter().enumerate().any(|(offset, &b)| {
        b == b'>'
            && bytes[..from + offset]
                .trim_ascii_end()
                .last_chunk::<6>()
                .is_some_and(|name| name.eq_ignore_ascii_case(b"</head"))
    })
}

/// Finds the earliest ASCII case-insensitive match of any whole tag name in
/// `haystack`. Text such as `<bodyguard>` or `</headed>` is not the tag.
fn find_ascii_icase_min(haystack: &[u8], needles: &[&[u8]]) -> Option<usize> {
    needles
        .iter()
        .filter_map(|needle| {
            haystack
                .windows(needle.len())
                .enumerate()
                .find_map(|(start, window)| {
                    (window.eq_ignore_ascii_case(needle)
                        && haystack
                            .get(start + needle.len())
                            .is_none_or(|b| b.is_ascii_whitespace() || matches!(*b, b'>' | b'/')))
                    .then_some(start)
                })
        })
        .min()
}

/// Reads a page's OpenGraph data, with the usual fallbacks (Twitter cards,
/// `<title>`, `<meta name="description">`). `None` if the page has nothing
/// worth a card.
pub fn parse_open_graph(html: &str, page_url: &str) -> Option<LinkPreview> {
    let html = &html[..floor_boundary(html, MAX_PAGE_BYTES)];
    // Locate the end of `<head>` without allocating a lowercased copy of the
    // entire 2 MiB document.
    let head_end =
        find_ascii_icase_min(html.as_bytes(), &[b"</head", b"<body"]).unwrap_or(html.len());
    let head = &html[..head_end];
    let head_lower = head.to_ascii_lowercase();

    let mut meta: HashMap<String, String> = HashMap::new();
    let mut from = 0;
    while let Some(offset) = head_lower[from..].find("<meta") {
        let start = from + offset;
        let after = head_lower.as_bytes().get(start + 5).copied();
        let Some(end) = tag_end(head, start) else {
            break;
        };
        from = end + 1;
        // `<metadata>` is not a meta tag.
        if after.is_some_and(|b| !b.is_ascii_whitespace() && b != b'/') {
            continue;
        }
        let attrs = attributes(&head[start..end]);
        let key = ["property", "name", "itemprop"]
            .iter()
            .filter_map(|name| attrs.get(*name))
            .find(|value| !value.is_empty())
            .map(|value| value.to_ascii_lowercase());
        if let (Some(key), Some(content)) = (key, attrs.get("content")) {
            meta.entry(key).or_insert_with(|| content.clone());
        }
    }
    let title_tag = find_ascii_icase_min(head.as_bytes(), &[b"<title"]).and_then(|start| {
        let open_end = tag_end(head, start)? + 1;
        let close = open_end + find_ascii_icase_min(&head.as_bytes()[open_end..], &[b"</title"])?;
        Some(&head[open_end..close])
    });
    let first = |keys: &[&str]| -> Option<&String> { keys.iter().find_map(|key| meta.get(*key)) };

    let color = meta
        .get("theme-color")
        .map(|value| value.trim())
        .filter(|value| is_hex_color(value))
        .map(str::to_owned);
    let preview = LinkPreview {
        title: first(&["og:title", "twitter:title"])
            .map(String::as_str)
            .or(title_tag)
            .and_then(|v| clean(v, 300)),
        description: first(&["og:description", "twitter:description", "description"])
            .and_then(|v| clean(v, 600)),
        site_name: first(&["og:site_name", "application-name"]).and_then(|v| clean(v, 100)),
        image: first(&[
            "og:image",
            "og:image:url",
            "og:image:secure_url",
            "twitter:image",
        ])
        .and_then(|v| absolute_http(v, page_url))
        .map(PreviewImage::Http),
        color,
        video: is_video_link(page_url),
    };
    preview.has_content().then_some(preview)
}

fn is_hex_color(value: &str) -> bool {
    value.strip_prefix('#').is_some_and(|hex| {
        matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit())
    })
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

impl LinkPreview {
    fn has_content(&self) -> bool {
        self.title.is_some() || self.description.is_some() || self.image.is_some()
    }
}

/// Turns the homeserver's `preview_url` answer into a card (the picture stays
/// `mxc://`).
pub fn preview_from_server(json: &str, page_url: &str) -> Option<LinkPreview> {
    let value: Value = serde_json::from_str(json).ok()?;
    let text = |key: &str, limit| value.get(key)?.as_str().and_then(|v| clean(v, limit));
    let image = value
        .get("og:image")
        .and_then(Value::as_str)
        .and_then(|image| {
            if image.starts_with("mxc://") {
                Some(PreviewImage::Mxc(image.to_owned()))
            } else {
                absolute_http(image, page_url).map(PreviewImage::Http)
            }
        });
    let preview = LinkPreview {
        title: text("og:title", 300),
        description: text("og:description", 600),
        site_name: text("og:site_name", 100),
        image,
        color: None,
        video: is_video_link(page_url),
    };
    preview.has_content().then_some(preview)
}

/// The card of what the homeserver said. Servers describe a link to a picture
/// like a page with nothing but a picture, at most with the name of the file.
fn card_from_server(preview: LinkPreview) -> LinkCard {
    let file_name = |text: &String| {
        let extension = text.rsplit_once('.').map(|(_, extension)| extension);
        extension.is_some_and(|extension| {
            ["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
    };
    match &preview {
        LinkPreview {
            title: None,
            site_name: None,
            description,
            image: Some(image),
            video: false,
            ..
        } if description.as_ref().is_none_or(file_name) => LinkCard::Picture(image.clone()),
        _ => LinkCard::Page(preview),
    }
}

const POST_HOSTS: [&str; 5] = [
    "x.com",
    "twitter.com",
    "fxtwitter.com",
    "fixupx.com",
    "vxtwitter.com",
];

/// FxTwitter turns away requests that do not say who they are (401), so the
/// post client must always send this.
const POST_USER_AGENT: &str = "Diddy/1.0 (Matrix client; +https://github.com/DiddyDevs/diddy)";

/// The ID of the post a link to X points at.
pub fn x_post_id(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("mobile."))
        .unwrap_or(&host);
    if !POST_HOSTS.contains(&host) {
        return None;
    }
    let segments: Vec<&str> = url.path().trim_matches('/').split('/').collect();
    let id = match segments.as_slice() {
        [user, "status", id] | [user, "status", id, ..]
            if !user.is_empty() && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            id
        }
        ["i", "web", "status", id] => id,
        ["status", id] if matches!(host, "fxtwitter.com" | "fixupx.com" | "vxtwitter.com") => id,
        _ => return None,
    };
    // `/status/<id>/photo/1` and `/status/<id>/video/1` are fine, nothing else.
    if let [_, "status", _, tail @ ..] = segments.as_slice() {
        match tail {
            [] => {}
            [kind, number] if matches!(*kind, "photo" | "video") && is_digits(number, 3) => {}
            _ => return None,
        }
    }
    is_digits(id, 20).then(|| (*id).to_owned())
}

fn is_digits(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

fn trimmed(value: Option<&Value>, limit: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| {
            s.trim()
                .chars()
                .filter(|c| {
                    matches!(c, '\n' | '\t')
                        || !(c.is_control()
                            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
                })
                .take(limit)
                .collect()
        })
        .unwrap_or_default()
}

/// Each adapter supplies the exact HTTPS media host it accepts.
fn media_url(value: Option<&Value>, host: &str) -> Option<String> {
    let text = value?.as_str().filter(|v| v.len() <= 4096)?;
    trusted_media_url(text, host)
}

fn trusted_media_url(text: &str, host: &str) -> Option<String> {
    let url = Url::parse(text).ok()?;
    (url.scheme() == "https"
        && url.port().is_none()
        && url.host_str() == Some(host)
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.to_string())
}

fn parse_post_media(value: Option<&Value>) -> Vec<SocialPostMedia> {
    let Some(media) = value.filter(|v| v.is_object()) else {
        return Vec::new();
    };
    let entries: Vec<&Value> = match media.get("all").and_then(Value::as_array) {
        Some(all) => all.iter().collect(),
        None => ["photos", "videos"]
            .iter()
            .filter_map(|key| media.get(*key).and_then(Value::as_array))
            .flatten()
            .collect(),
    };
    entries
        .into_iter()
        .take(4)
        .filter_map(|entry| match entry.get("type").and_then(Value::as_str)? {
            "photo" => Some(SocialPostMedia::Photo {
                url: media_url(entry.get("url"), "pbs.twimg.com")?,
                alt: trimmed(entry.get("altText"), 1000),
            }),
            "video" | "gif" => Some(SocialPostMedia::Video {
                url: media_url(entry.get("url"), "video.twimg.com")?,
                poster: media_url(entry.get("thumbnail_url"), "pbs.twimg.com"),
            }),
            _ => None,
        })
        .collect()
}

fn parse_post_content(tweet: &Value) -> Option<SocialPostContent> {
    if tweet["possibly_sensitive"] == true || tweet["sensitive"] == true {
        return None;
    }
    let id = tweet.get("id")?.as_str()?;
    let author = tweet.get("author")?;
    let handle = author.get("screen_name")?.as_str()?;
    if !is_digits(id, 20)
        || handle.is_empty()
        || handle.len() > 50
        || !handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let name = trimmed(author.get("name"), 100);
    let count = |key: &str| tweet.get(key).and_then(Value::as_u64);
    Some(SocialPostContent {
        platform: "X",
        link: format!("https://x.com/i/status/{id}"),
        id: id.to_owned(),
        handle: handle.to_owned(),
        author: if name.is_empty() {
            handle.to_owned()
        } else {
            name
        },
        text: trimmed(tweet.get("text"), 25_000),
        media: parse_post_media(tweet.get("media")),
        avatar: media_url(author.get("avatar_url"), "pbs.twimg.com"),
        verified: author
            .pointer("/verification/verified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        created: tweet.get("created_timestamp").and_then(Value::as_i64),
        replies: count("replies"),
        reposts: count("retweets"),
        likes: count("likes"),
        views: count("views"),
    })
}

/// Reads FxTwitter's answer for the post `requested_id`.
pub fn parse_x_post(json: &str, requested_id: &str) -> Option<SocialPost> {
    let response: Value = serde_json::from_str(json).ok()?;
    if response.get("code")?.as_i64()? != 200 {
        return None;
    }
    let tweet = response.get("tweet")?;
    if tweet.get("id")?.as_str()? != requested_id {
        return None;
    }
    let post = parse_post_content(tweet)?;
    let quote = tweet.get("quote").and_then(parse_post_content);
    (!post.text.is_empty() || !post.media.is_empty() || quote.is_some())
        .then_some(SocialPost { post, quote })
}

// ---------------------------------------------------------------------------
// Network

/// Bounded LRU cache for link preview cards so hitting `MAX_KEPT` evicts only
/// the oldest entry instead of wiping the whole cache.
#[derive(Default)]
struct Kept {
    entries: HashMap<String, Option<Arc<LinkCard>>>,
    order: std::collections::VecDeque<String>,
}

impl Kept {
    fn get(&mut self, key: &str) -> Option<Option<Arc<LinkCard>>> {
        let value = self.entries.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_owned());
        Some(value)
    }

    fn insert(&mut self, key: String, value: Option<Arc<LinkCard>>) {
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        } else {
            while self.entries.len() >= MAX_KEPT {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
        self.order.clear();
        self.order.shrink_to_fit();
    }
}

/// Drops cached link preview cards when nobody looks or on sign-out.
pub(crate) fn clear_cache() {
    kept()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// How long to remember that a homeserver does not support `/preview_url`.
const UNSUPPORTED_PREVIEW_TTL: Duration = Duration::from_secs(30 * 60);

/// Where a picture from the web (`og:image`, X photos and avatars) is in the
/// account's encrypted media store, next to the Matrix media and under the same
/// limits, so that it is downloaded once and not each time it left the memory.
fn web_image_request(url: &str) -> MediaRequestParameters {
    let id = hex::encode(Sha256::digest(url));
    MediaRequestParameters {
        source: MediaSource::Plain(format!("mxc://{}/{id}", media::WEB_PICTURE_SERVER).into()),
        format: MediaFormat::File,
    }
}

/// Reads the picture from the store, or downloads and stores it.
async fn stored_web_image(client: Option<Client>, url: &str, consent: Consent) -> Result<Vec<u8>> {
    let request = web_image_request(url);
    media::stored(client.as_ref(), &request, async {
        anyhow::ensure!(consent.permits(url), "Preview disabled");
        fetch_web_image(url).await
    })
    .await
}

#[derive(Default)]
struct UnsupportedPreviewServers {
    servers: HashMap<String, Instant>,
}

impl UnsupportedPreviewServers {
    fn is_unsupported(&self, server: &str, now: Instant) -> bool {
        self.servers
            .get(server)
            .is_some_and(|at| now.saturating_duration_since(*at) < UNSUPPORTED_PREVIEW_TTL)
    }

    fn mark(&mut self, server: String, now: Instant) {
        self.servers
            .retain(|_, at| now.saturating_duration_since(*at) < UNSUPPORTED_PREVIEW_TTL);
        self.servers.insert(server, now);
    }
}

fn unsupported_preview_servers() -> &'static Mutex<UnsupportedPreviewServers> {
    static SERVERS: OnceLock<Mutex<UnsupportedPreviewServers>> = OnceLock::new();
    SERVERS.get_or_init(Mutex::default)
}

/// Whether a `/preview_url` error indicates the homeserver has disabled or does
/// not implement URL previews.
///
/// A 403 says nothing about the server: Synapse answers it for a single link
/// whose address is blocked, other servers for a site that is not on their
/// list. Taking it for the whole server would make the app read every linked
/// page itself and show the user's address to those sites. A 404 with another
/// error code than `M_UNRECOGNIZED` is about the link, too.
fn is_unsupported_preview_error(kind: Option<&ErrorKind>, status: Option<u16>) -> bool {
    matches!(kind, Some(ErrorKind::Unrecognized))
        || matches!(status, Some(405 | 501))
        || (kind.is_none() && status == Some(404))
}

async fn fetch_web_image_cached(
    client: Option<Client>,
    url: String,
    consent: Consent,
) -> Result<Arc<Vec<u8>>> {
    media::shared_download(
        format!("web:{url}"),
        stored_web_image(client, &url, consent),
    )
    .await
}

fn kept() -> &'static Mutex<Kept> {
    static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default)
}

/// The answer kept for a link: `Some(None)` if there was nothing worth a card.
fn kept_card(key: &str) -> Option<Option<Arc<LinkCard>>> {
    kept()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(key)
}

/// Previews the homeserver is asked for at once. It does the reading, so one
/// that takes long costs the app only the wait.
const MAX_SERVER_PREVIEWS: usize = 12;
/// Cap concurrent external web preview fetches so scrolling a link-heavy room
/// does not open dozens of simultaneous TLS connections and HTML buffers.
const MAX_CONCURRENT_LINK_FETCHES: usize = 6;

/// How many requests for cards may be on their way at once, for each of the two
/// who are asked: links that keep one waiting must not hold up the other. The
/// links asked for last come first, as the others may be scrolled past.
struct Turns {
    server: Slots,
    web: Slots,
}

impl Turns {
    fn new(server: usize, web: usize) -> Self {
        Self {
            server: Slots::new(server, Order::NewestFirst),
            web: Slots::new(web, Order::NewestFirst),
        }
    }
}

static TURNS: LazyLock<Turns> =
    LazyLock::new(|| Turns::new(MAX_SERVER_PREVIEWS, MAX_CONCURRENT_LINK_FETCHES));

/// A post is exclusive. Only ordinary web pages can try the homeserver
/// first and the site second. Each request releases its own turn, and keeps
/// its place among the links from one queue to the next.
/// `known` is what another request for the link found in the meantime.
async fn make_card(
    turns: &Turns,
    known: impl Fn() -> Option<Option<Arc<LinkCard>>>,
    post: Option<impl Future<Output = Result<Option<SocialPost>>>>,
    server: Option<impl Future<Output = Result<Option<LinkPreview>>>>,
    page: Option<impl Future<Output = Result<Option<LinkCard>>>>,
) -> Result<Option<Arc<LinkCard>>> {
    let place = Place::take();
    if let Some(post) = post {
        let _turn = turns.web.acquire_at(place).await?;
        if let Some(card) = known() {
            return Ok(card);
        }
        match post.await {
            Ok(Some(post)) => return Ok(Some(Arc::new(LinkCard::SocialPost(Box::new(post))))),
            Ok(None) => {}
            Err(_) => tracing::debug!("social preview unavailable"),
        }
        return Ok(None);
    }
    if let Some(server) = server {
        let _turn = turns.server.acquire_at(place).await?;
        if let Some(card) = known() {
            return Ok(card);
        }
        match server.await {
            Ok(Some(preview)) => return Ok(Some(Arc::new(card_from_server(preview)))),
            Ok(None) => {}
            // Servers without previews answer with an error.
            Err(err) => tracing::debug!("the server has no preview: {err:#}"),
        }
    }
    let Some(page) = page else {
        return Ok(None);
    };
    let _turn = turns.web.acquire_at(place).await?;
    if let Some(card) = known() {
        return Ok(card);
    }
    Ok(page.await?.map(Arc::new))
}

fn cache_key(url: &str, encrypted: bool) -> String {
    format!("{}{url}", if encrypted { "e:" } else { "p:" })
}

#[cfg(not(target_family = "wasm"))]
fn web_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = diddy_proxy::client()
        // Many sites only put OpenGraph tags into pages for known crawlers.
        .user_agent(
            "Mozilla/5.0 (compatible; Diddy/1.0; +https://github.com/DiddyDevs/diddy) facebookexternalhit/1.1",
        )
        .timeout(PAGE_TIMEOUT)
        .dns_resolver(PublicDnsResolver)
        // A redirect could bypass a provider switch.
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

#[cfg(not(target_family = "wasm"))]
fn post_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = diddy_proxy::client()
        .user_agent(POST_USER_AGENT)
        .dns_resolver(PublicDnsResolver)
        .timeout(POST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

/// Reads at most `limit` bytes of the body, stopping early when `done` says so.
async fn read_limited(
    response: reqwest::Response,
    limit: usize,
    done: impl Fn(&[u8], usize) -> bool,
) -> Result<Vec<u8>> {
    let mut body: Vec<u8> = Vec::new();
    use futures_util::TryStreamExt as _;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.try_next().await? {
        let searched_from = body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(limit - body.len())]);
        if body.len() >= limit {
            break;
        }
        if done(&body, searched_from) {
            break;
        }
    }
    Ok(body)
}

fn content_type(response: &reqwest::Response) -> String {
    response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// What a link leads to.
enum Linked {
    /// The start of a page (only the head, see [`MAX_PAGE_BYTES`]).
    Page(String),
    Picture,
}

#[cfg(not(target_family = "wasm"))]
async fn fetch_linked(url: &str) -> Result<Linked> {
    let parsed = Url::parse(url)?;
    if !allowed_url(&parsed) {
        bail!("only links to public web pages are read");
    }
    let response = web_client()?
        .get(parsed)
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,image/*;q=0.8",
        )
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("the page answered {}", response.status());
    }
    let kind = content_type(&response);
    if kind.starts_with("image/") {
        return Ok(Linked::Picture);
    }
    if !kind.contains("html") {
        bail!("neither a web page nor a picture");
    }
    let body = read_limited(response, MAX_PAGE_BYTES, head_ended_since).await?;
    Ok(Linked::Page(String::from_utf8_lossy(&body).into_owned()))
}

async fn fetch_post(request: social::Request) -> Result<Option<SocialPost>> {
    let Some(endpoint) = &request.endpoint else {
        return Ok(request.parse(&[]));
    };
    #[cfg(not(target_family = "wasm"))]
    let body = {
        let response = post_client()?.get(endpoint.clone()).send().await?;
        if !response.status().is_success() {
            return Ok(None);
        }
        read_limited(response, MAX_POST_BYTES + 1, |_, _| false).await?
    };
    #[cfg(target_family = "wasm")]
    let (_, body) = browser::get(
        endpoint.as_str(),
        "application/json",
        MAX_POST_BYTES + 1,
        POST_TIMEOUT,
    )
    .await?;
    if body.len() > MAX_POST_BYTES {
        return Ok(None);
    }
    Ok(request.parse(&body))
}

/// Only reached on Play. The decoder needs the whole file, so reject
/// oversized responses rather than handing it a truncated MP4.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn fetch_post_video(url: &str) -> Result<Vec<u8>> {
    const LIMIT: usize = 64 * 1024 * 1024;
    let Some(url) = trusted_media_url(url, "video.twimg.com") else {
        bail!("invalid X video URL");
    };
    let response = post_client()?
        .get(url)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    if !response.status().is_success() || !content_type(&response).starts_with("video/") {
        bail!("no video available");
    }
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        bail!("video too large");
    }
    let bytes = read_limited(response, LIMIT + 1, |_, _| false).await?;
    if bytes.len() > LIMIT {
        bail!("video too large");
    }
    Ok(bytes)
}

/// A picture on the web, for a card. Only public hosts, only pictures.
#[cfg(not(target_family = "wasm"))]
pub async fn fetch_web_image(url: &str) -> Result<Vec<u8>> {
    let parsed = Url::parse(url)?;
    if !allowed_url(&parsed) {
        bail!("only pictures on public hosts are loaded");
    }
    let response = web_client()?
        .get(parsed)
        .header(reqwest::header::ACCEPT, "image/*")
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("the picture answered {}", response.status());
    }
    if !content_type(&response).starts_with("image/") {
        bail!("not a picture");
    }
    let body = read_limited(response, MAX_IMAGE_BYTES + 1, |_, _| false).await?;
    anyhow::ensure!(body.len() <= MAX_IMAGE_BYTES, "Image too large");
    Ok(body)
}

/// The card of a page that the app reads itself.
async fn read_page(url: &str) -> Result<Option<LinkCard>> {
    Ok(match fetch_linked(url).await? {
        Linked::Page(html) => parse_open_graph(&html, url).map(LinkCard::Page),
        Linked::Picture => Some(LinkCard::Picture(PreviewImage::Http(url.to_owned()))),
    })
}

/// Largest song preview loaded (they are about 30 seconds).
const MAX_PREVIEW_BYTES: usize = 8 * 1024 * 1024;

/// The audio preview of a music card, only from Apple's or Spotify's audio
/// hosts (see [`crate::music_card::preview_allowed`]).
#[cfg(not(target_family = "wasm"))]
pub async fn fetch_music_preview(url: &str) -> Result<Vec<u8>> {
    if !crate::music_card::preview_allowed(url) {
        bail!("previews are only played from the music services");
    }
    let parsed = Url::parse(url)?;
    if !allowed_url(&parsed) {
        bail!("only previews on public hosts are loaded");
    }
    let response = web_client()?
        .get(parsed)
        .header(reqwest::header::ACCEPT, "audio/*")
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("the preview answered {}", response.status());
    }
    read_limited(response, MAX_PREVIEW_BYTES, |_, _| false).await
}

impl Core {
    /// The card for one link. In an unencrypted room the homeserver makes it
    /// (the page is read here if the server has nothing); in an encrypted room
    /// only the app reads the page, so the link never reaches the server.
    /// Reserved social URLs only use their selected adapter. A settings
    /// change invalidates queued requests before they get a network turn.
    pub fn link_card(
        &self,
        url: String,
        timestamp_ms: u64,
        encrypted: bool,
        consent: Consent,
    ) -> CoreFuture<Option<Arc<LinkCard>>> {
        let core = self.clone();
        self.run(async move {
            if !consent.permits(&url) {
                return Ok(None);
            }
            let parsed = Url::parse(&url)?;
            let web = Source::of(&parsed) == Source::Web;
            let key = cache_key(&url, encrypted);
            let known = || {
                if !consent.current() {
                    Some(None)
                } else {
                    kept_card(&key)
                }
            };
            if let Some(known) = known() {
                return Ok(known);
            }
            let card = make_card(
                &TURNS,
                known,
                social::Request::new(&parsed).map(fetch_post),
                (web && !encrypted).then(|| core.server_preview(&url, timestamp_ms)),
                (web && is_fetchable_link(&url)).then(|| read_page(&url)),
            )
            .await?;
            if !consent.current() {
                return Ok(None);
            }
            let mut kept = kept().lock().unwrap_or_else(PoisonError::into_inner);
            kept.insert(key, card.clone());
            Ok(card)
        })
    }

    async fn server_preview(&self, url: &str, timestamp_ms: u64) -> Result<Option<LinkPreview>> {
        let client = self.client().await?;
        let server = client.homeserver().to_string();
        if unsupported_preview_servers()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_unsupported(&server, Instant::now())
        {
            return Ok(None);
        }
        let ts = UInt::new(timestamp_ms).map(MilliSecondsSinceUnixEpoch);
        match crate::other_servers::link_preview(&client, url, ts).await {
            Ok(data) => Ok(data.and_then(|json| preview_from_server(json.get(), url))),
            Err(err) => {
                let status = err
                    .as_client_api_error()
                    .map(|error| error.status_code.as_u16());
                if is_unsupported_preview_error(err.client_api_error_kind(), status) {
                    unsupported_preview_servers()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .mark(server, Instant::now());
                }
                Err(crate::tasks::error(err))
            }
        }
    }

    /// The audio of a music card's preview.
    pub fn fetch_music_preview(&self, url: String) -> CoreFuture<Arc<Vec<u8>>> {
        self.run(async move { Ok(Arc::new(fetch_music_preview(&url).await?)) })
    }

    /// The bytes of a card's picture.
    pub fn fetch_link_image(
        &self,
        image: PreviewImage,
        consent: Consent,
    ) -> CoreFuture<Arc<Vec<u8>>> {
        match image {
            PreviewImage::Mxc(uri) => self.fetch_scaled_thumbnail(uri, 800, 600),
            PreviewImage::Http(url) => {
                let core = self.clone();
                self.run(async move {
                    fetch_web_image_cached(core.client().await.ok(), url, consent).await
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_preview_errors_are_recognized_and_expire() {
        assert!(is_unsupported_preview_error(
            Some(&ErrorKind::Unrecognized),
            Some(404)
        ));
        // One blocked link must not turn off the previews of all others.
        assert!(!is_unsupported_preview_error(
            Some(&ErrorKind::Forbidden),
            Some(403)
        ));
        assert!(!is_unsupported_preview_error(
            Some(&ErrorKind::Unknown),
            Some(403)
        ));
        assert!(!is_unsupported_preview_error(None, Some(403)));
        assert!(!is_unsupported_preview_error(
            Some(&ErrorKind::NotFound),
            Some(404)
        ));
        assert!(is_unsupported_preview_error(None, Some(404)));
        assert!(is_unsupported_preview_error(None, Some(405)));
        assert!(is_unsupported_preview_error(None, Some(501)));
        assert!(!is_unsupported_preview_error(None, Some(500)));
        assert!(!is_unsupported_preview_error(None, Some(429)));
        assert!(!is_unsupported_preview_error(None, None));

        let mut servers = UnsupportedPreviewServers::default();
        let now = Instant::now();
        let server = "https://matrix.example.org/".to_owned();
        assert!(!servers.is_unsupported(&server, now));
        servers.mark(server.clone(), now);
        assert!(servers.is_unsupported(&server, now + Duration::from_secs(60)));
        assert!(!servers.is_unsupported(&server, now + UNSUPPORTED_PREVIEW_TTL));
    }

    type Asked<T> = std::future::Ready<Result<Option<T>>>;

    /// A source that is not asked for the link.
    fn none<T>() -> Option<Asked<T>> {
        None
    }

    /// A source that has nothing for it.
    fn nothing<T>() -> Option<Asked<T>> {
        Some(std::future::ready(Ok(None)))
    }

    /// A source that must not be asked any more: there is a card.
    fn needless<T>() -> Option<Asked<T>> {
        Some(std::future::ready(Err(anyhow::anyhow!("asked in vain"))))
    }

    fn titled(title: &str) -> LinkPreview {
        LinkPreview {
            title: Some(title.to_owned()),
            ..LinkPreview::default()
        }
    }

    fn unknown() -> Option<Option<Arc<LinkCard>>> {
        None
    }

    #[tokio::test]
    async fn links_that_keep_the_homeserver_waiting_do_not_hold_up_pages() {
        let turns = Turns::new(1, 1);
        let dead = make_card(
            &turns,
            unknown,
            none(),
            Some(std::future::pending()),
            none(),
        );
        tokio::pin!(dead);
        assert!(futures_util::poll!(&mut dead).is_pending());

        let page = LinkCard::Page(titled("Page"));
        let read = std::future::ready(Ok(Some(page.clone())));
        let card = make_card(&turns, unknown, none(), none(), Some(read)).await;
        assert_eq!(card.unwrap().as_deref(), Some(&page));
    }

    #[tokio::test]
    async fn missing_or_blocked_posts_never_trigger_web_fallback() {
        let turns = Turns::new(1, 1);
        for answer in [nothing(), needless()] {
            let server = async { panic!("sent a social URL to the homeserver") };
            let page = async { panic!("sent a social URL to the site") };
            assert!(
                make_card(&turns, unknown, answer, Some(server), Some(page))
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn nobody_keeps_a_turn_while_waiting_for_another() {
        let turns = Turns::new(1, 1);
        let reading = make_card(
            &turns,
            unknown,
            none(),
            nothing(),
            Some(std::future::pending()),
        );
        tokio::pin!(reading);
        assert!(futures_util::poll!(&mut reading).is_pending());
        assert_eq!(turns.web.available_permits(), 0);
        assert_eq!(turns.server.available_permits(), 1);

        let waiting = make_card(&turns, unknown, none(), nothing(), nothing());
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        assert_eq!(turns.server.available_permits(), 1);
    }

    #[tokio::test]
    async fn a_site_is_not_asked_once_the_homeserver_has_a_card() {
        let turns = Turns::new(1, 1);
        let answer = std::future::ready(Ok(Some(titled("Server"))));
        let card = make_card(&turns, unknown, none(), Some(answer), needless()).await;
        assert_eq!(
            card.unwrap().as_deref(),
            Some(&LinkCard::Page(titled("Server")))
        );
    }

    #[tokio::test]
    async fn a_card_made_while_waiting_is_not_asked_for_again() {
        let turns = Turns::new(1, 1);
        let made = std::cell::RefCell::new(None::<Option<Arc<LinkCard>>>);
        let turn = turns.web.try_acquire_many(1).unwrap();
        let late = make_card(&turns, || made.borrow().clone(), none(), none(), needless());
        tokio::pin!(late);
        assert!(futures_util::poll!(&mut late).is_pending());
        let card = Arc::new(LinkCard::Page(titled("Other request")));
        *made.borrow_mut() = Some(Some(card.clone()));
        drop(turn);
        assert_eq!(late.await.unwrap(), Some(card));
    }

    #[tokio::test]
    async fn links_scrolled_past_come_after_those_on_screen() {
        let turns = Turns::new(2, 1);
        let busy = turns.web.try_acquire_many(1).unwrap();
        // The homeserver takes long to say that it has nothing for this one.
        let (answer, answered) = tokio::sync::oneshot::channel::<()>();
        let server = async move {
            answered.await?;
            anyhow::Ok(None::<LinkPreview>)
        };
        let past = make_card(&turns, unknown, none(), Some(server), nothing());
        tokio::pin!(past);
        assert!(futures_util::poll!(&mut past).is_pending());
        let shown = make_card(&turns, unknown, none(), nothing(), nothing());
        tokio::pin!(shown);
        assert!(futures_util::poll!(&mut shown).is_pending());
        // It joins the queue for the web last and is still the older one.
        answer.send(()).unwrap();
        assert!(futures_util::poll!(&mut past).is_pending());

        drop(busy);
        assert!(futures_util::poll!(&mut past).is_pending());
        assert!(futures_util::poll!(&mut shown).is_ready());
        assert!(futures_util::poll!(&mut past).is_ready());
    }

    #[test]
    fn urls_are_distinct_ordered_and_trimmed() {
        let body = "see https://example.com/a, and (https://example.org/b) then https://example.com/a. \
                    Also http://x.test/p?q=1&r=2!";
        assert_eq!(
            extract_urls(body),
            [
                "https://example.com/a",
                "https://example.org/b",
                "http://x.test/p?q=1&r=2"
            ]
        );
    }

    #[test]
    fn urls_keep_their_own_brackets_and_skip_mentions() {
        assert_eq!(
            extract_urls(
                "https://en.wikipedia.org/wiki/Rust_(language) and https://matrix.to/#/@a:b.c"
            ),
            ["https://en.wikipedia.org/wiki/Rust_(language)"]
        );
        assert!(extract_urls("no links, ftp://x.y and example.com").is_empty());
        assert!(extract_urls("HTTPS://EXAMPLE.COM/x").len() == 1);
    }

    #[test]
    fn at_most_five_urls() {
        let body: String = (0..9).map(|i| format!("https://e.test/{i} ")).collect();
        assert_eq!(extract_urls(&body).len(), MAX_CARDS_PER_MESSAGE);
    }

    #[test]
    fn public_and_local_hosts() {
        for host in [
            "example.com",
            "www.youtube.com",
            "8.8.8.8",
            "172.32.0.1",
            "[2001:4860::8888]",
        ] {
            assert!(is_public_host(host), "{host}");
        }
        for host in [
            "localhost",
            "router",
            "nas.local",
            "x.lan",
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.178.62",
            "169.254.0.1",
            "100.64.0.1",
            "0.0.0.0",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "192.0.0.1",
            "192.88.99.1",
            "203.0.113.1",
            "[::1]",
            "[fd00::1]",
            "[fe80::1]",
            "[::ffff:127.0.0.1]",
            "",
        ] {
            assert!(!is_public_host(host), "{host}");
        }
        for host in [
            "::ffff:127.0.0.1",
            "::127.0.0.1",
            "64:ff9b::808:808",
            "64:ff9b::172.16.0.1",
            "2002::1",
            "fe80::1",
            "fec1::1",
            "2001:db8::1",
        ] {
            assert!(!is_public_ip(host.parse::<IpAddr>().unwrap()), "{host}");
        }
        assert!(is_fetchable_link("https://example.com/x"));
        assert!(!is_fetchable_link("https://localhost/x"));
        assert!(!is_fetchable_link("ftp://example.com/x"));
    }

    #[test]
    fn resolved_addresses_are_checked_as_a_whole() {
        // Every answer must be public: a mixed answer is refused instead of
        // using the public entry while another entry is local.
        let mixed = checked_public_addrs([
            SocketAddr::from(([8, 8, 8, 8], 0)),
            SocketAddr::from(([127, 0, 0, 1], 0)),
        ])
        .unwrap_err();
        assert!(mixed.to_string().contains("non-public"));
        assert!(checked_public_addrs([]).is_err());
        assert!(checked_public_addrs([SocketAddr::from(([127, 0, 0, 1], 0))]).is_err());
        // IPv6 metadata (flow information, scope) is cleared before connecting.
        let public_v6 =
            std::net::SocketAddrV6::new("2001:4860:4860::8888".parse().unwrap(), 0, 0x1234, 0);
        let public = checked_public_addrs([SocketAddr::V6(public_v6)]).unwrap();
        let SocketAddr::V6(addrs) = public[0] else {
            unreachable!();
        };
        assert_eq!(addrs.flowinfo(), 0);
        assert_eq!(addrs.port(), 0);
    }

    #[test]
    fn encrypted_rooms_use_their_own_switch() {
        assert!(previews_enabled(false, true, false));
        assert!(!previews_enabled(false, false, true));
        assert!(previews_enabled(true, false, true));
        assert!(!previews_enabled(true, true, false));
    }

    #[test]
    fn hostile_text_is_read_in_linear_time() {
        // Trimming recounted the brackets for every character, and each link
        // searched the rest of the body for the scheme it does not use.
        for body in [
            format!("http://a.test/{}", ")".repeat(200_000)),
            "http://a.test ".repeat(40_000),
        ] {
            let started = std::time::Instant::now();
            extract_urls(&body);
            assert!(started.elapsed().as_secs() < 3, "{:?}", started.elapsed());
        }
        assert_eq!(
            extract_urls("(https://a.test/x_(y)) https://a.test/))."),
            ["https://a.test/x_(y)", "https://a.test/"]
        );
        assert!(extract_urls(&format!("https://a.test/{}", "a".repeat(2_100))).is_empty());

        let ampersands = "&".repeat(2_000_000);
        let started = std::time::Instant::now();
        assert_eq!(decode_entities(&ampersands), ampersands);
        assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(
            decode_entities("a &amp; b &lt;c&gt; &#39;d&#x27; &bogus; &"),
            "a & b <c> 'd' &bogus; &"
        );
        assert_eq!(decode_entities("&#0;x"), "&#0;x");
        assert_eq!(clean("  a \n b  ", 10).as_deref(), Some("a b"));
        assert_eq!(clean("abcdefghij", 4).as_deref(), Some("abcd…"));
        assert_eq!(clean(" \n ", 4), None);
    }

    #[test]
    fn open_graph_is_read_from_the_head() {
        let html = r##"<html><head>
            <title>Fallback title</title>
            <meta property="og:title" content="Rust &amp; Matrix">
            <meta property='og:description' content='A  long
              description'>
            <meta property="og:site_name" content="Example">
            <meta property="og:image" content="/img/cover.png">
            <meta name="theme-color" content="#ff6fa5">
            <meta property="og:title" content="Second wins nothing">
            </head><body><meta property="og:title" content="Body"></body></html>"##;
        let preview = parse_open_graph(html, "https://example.com/post").expect("a card");
        assert_eq!(preview.title.as_deref(), Some("Rust & Matrix"));
        assert_eq!(preview.description.as_deref(), Some("A long description"));
        assert_eq!(preview.site_name.as_deref(), Some("Example"));
        assert_eq!(
            preview.image,
            Some(PreviewImage::Http(
                "https://example.com/img/cover.png".into()
            ))
        );
        assert_eq!(preview.color.as_deref(), Some("#ff6fa5"));
        assert!(!preview.video);
    }

    #[test]
    fn open_graph_does_not_take_longer_names_for_head_tags() {
        let html = r##"<html><head><script>const a = "</headed>"; const b = "<bodyguard>";</script>
            <meta property="og:title" content="Still in the head">
            </head><body><p>Body</p></body></html>"##;
        let preview = parse_open_graph(html, "https://example.com/post").expect("a card");
        assert_eq!(preview.title.as_deref(), Some("Still in the head"));
        let html = r#"<html><head><titlerelated>Not a title</titlerelated>
            <title>Actual title</title></head><body></body></html>"#;
        let preview = parse_open_graph(html, "https://example.com/post").expect("a card");
        assert_eq!(preview.title.as_deref(), Some("Actual title"));
    }

    #[test]
    fn open_graph_falls_back_to_title_and_drops_local_pictures() {
        let html = "<head><TITLE> Plain\n page </TITLE><meta name=description content=\"Some text\">\
                    <meta property=og:image content=\"http://192.168.0.2/a.png\"></head>";
        let preview = parse_open_graph(html, "https://www.youtube.com/watch?v=1").expect("a card");
        assert_eq!(preview.title.as_deref(), Some("Plain page"));
        assert_eq!(preview.description.as_deref(), Some("Some text"));
        assert_eq!(preview.image, None);
        assert!(preview.video);
    }

    #[test]
    fn theme_color_takes_only_whole_hex_colors() {
        for (value, valid) in [
            ("#f0a", true),
            ("#ff6fa5", true),
            ("#ff6fa588", true),
            ("#ff6f", false),
            ("#12345", false),
            ("#1234567", false),
            ("#123456789", false),
            ("ff6fa5", false),
            ("#gggggg", false),
        ] {
            let html = format!(
                "<head><meta name=\"theme-color\" content=\"{value}\"><title>x</title></head>"
            );
            let preview = parse_open_graph(&html, "https://example.com").unwrap();
            assert_eq!(preview.color.is_some(), valid, "{value}");
        }
    }

    #[test]
    fn open_graph_ignores_empty_pages_and_other_tags() {
        assert_eq!(
            parse_open_graph("<head></head>", "https://example.com"),
            None
        );
        assert_eq!(
            parse_open_graph(
                "<head><metadata property=og:title content=x></head>",
                "https://e.com"
            ),
            None
        );
        assert_eq!(
            parse_open_graph(
                "<head><meta property=og:title content=\"a>b\"></head>",
                "https://e.com"
            )
            .and_then(|p| p.title)
            .as_deref(),
            Some("a>b")
        );
    }

    #[test]
    fn server_answers_become_cards() {
        let json = r#"{"og:title":"T","og:description":"D","og:site_name":"S","og:image":"mxc://s/abc","matrix:image:size":12}"#;
        let preview = preview_from_server(json, "https://e.com").expect("a card");
        assert_eq!(preview.title.as_deref(), Some("T"));
        assert_eq!(preview.image, Some(PreviewImage::Mxc("mxc://s/abc".into())));
        // Many pages have no picture; their text is a card too.
        let text = r#"{"og:title":"T","og:description":"D"}"#;
        let preview = preview_from_server(text, "https://e.com").expect("a card");
        assert_eq!(preview.title.as_deref(), Some("T"));
        assert_eq!(preview.image, None);
        assert_eq!(preview_from_server("{}", "https://e.com"), None);
        assert_eq!(preview_from_server("not json", "https://e.com"), None);
        // A picture on a local address is not loaded.
        let local = r#"{"og:title":"T","og:image":"http://10.0.0.1/a.png"}"#;
        assert_eq!(
            preview_from_server(local, "https://e.com").and_then(|p| p.image),
            None
        );
    }

    #[test]
    fn a_link_to_a_picture_is_the_picture() {
        let card = |json: &str| {
            card_from_server(preview_from_server(json, "https://example.org/a.png").unwrap())
        };
        let picture = LinkCard::Picture(PreviewImage::Mxc("mxc://s/abc".into()));
        // As Synapse answers it, without and with the name of the file.
        assert_eq!(
            card(r#"{"og:description":null,"og:image":"mxc://s/abc","og:image:type":"image/png"}"#),
            picture
        );
        assert_eq!(
            card(r#"{"og:description":"My cat.JPG","og:image":"mxc://s/abc"}"#),
            picture
        );
        // Pages with a picture.
        for page in [
            r#"{"og:title":"T","og:image":"mxc://s/abc"}"#,
            r#"{"og:site_name":"S","og:image":"mxc://s/abc"}"#,
            r#"{"og:description":"All about cats.","og:image":"mxc://s/abc"}"#,
            r#"{"og:description":"a.png"}"#,
        ] {
            assert!(matches!(card(page), LinkCard::Page(_)), "{page}");
        }
    }

    #[test]
    fn post_links_are_recognised() {
        for (link, id) in [
            ("https://x.com/jack/status/20", "20"),
            ("https://twitter.com/jack/status/20?s=20", "20"),
            ("https://www.x.com/jack/status/20/photo/1", "20"),
            (
                "https://mobile.twitter.com/i/web/status/1234567890123456789",
                "1234567890123456789",
            ),
            ("http://fxtwitter.com/a_b/status/5/", "5"),
            ("https://fxtwitter.com/status/20?ref=share", "20"),
            ("https://fixupx.com/status/21", "21"),
            ("https://vxtwitter.com/jack/status/22?s=20", "22"),
            ("https://www.fixupx.com/jack/status/23", "23"),
        ] {
            assert_eq!(x_post_id(link).as_deref(), Some(id), "{link}");
        }
        for link in [
            "https://x.com/jack",
            "https://x.com/jack/status/abc",
            "https://x.com/jack/status/20/likes",
            "https://x.com:8443/jack/status/20",
            "https://user@x.com/jack/status/20",
            "https://evil.example/jack/status/20",
            "https://x.com/ja ck/status/20",
            "https://x.com/jack/status/123456789012345678901",
        ] {
            assert_eq!(x_post_id(link), None, "{link}");
        }
    }

    #[test]
    fn only_x_video_hosts_can_supply_post_videos() {
        let host = "video.twimg.com";
        let valid = "https://video.twimg.com/a.mp4?tag=1";
        assert_eq!(trusted_media_url(valid, host).as_deref(), Some(valid));
        for url in [
            "http://video.twimg.com/a",
            "https://video.twimg.com:8443/a",
            "https://video.twimg.com.example/a",
            "https://user@video.twimg.com/a",
        ] {
            assert_eq!(trusted_media_url(url, host), None);
        }
    }

    #[test]
    fn posts_are_parsed_and_checked() {
        let json = r#"{"code":200,"tweet":{"id":"20","text":" just setting up ","author":{"name":"jack","screen_name":"jack"},
            "media":{"all":[{"type":"photo","url":"https://pbs.twimg.com/media/a.jpg","altText":"A"},
                            {"type":"photo","url":"https://evil.example/a.jpg"},
                            {"type":"video","url":"https://video.twimg.com/v.mp4","thumbnail_url":"https://pbs.twimg.com/t.jpg"}]},
            "quote":{"id":"19","text":"quoted","author":{"screen_name":"bob"}}}}"#;
        let post = parse_x_post(json, "20").expect("a post");
        assert_eq!(post.post.text, "just setting up");
        assert_eq!(post.post.author, "jack");
        assert_eq!(post.post.media.len(), 2);
        assert!(matches!(
            &post.post.media[1],
            SocialPostMedia::Video {
                poster: Some(_),
                ..
            }
        ));
        let quote = post.quote.expect("a quote");
        assert_eq!(quote.author, "bob");
        assert_eq!(quote.handle, "bob");
        // Another post than the one asked for, errors and bad handles are dropped.
        assert_eq!(parse_x_post(json, "21"), None);
        assert_eq!(parse_x_post(r#"{"code":404}"#, "20"), None);
        let bad = r#"{"code":200,"tweet":{"id":"20","text":"x","author":{"screen_name":"a b"}}}"#;
        assert_eq!(parse_x_post(bad, "20"), None);
        let empty = r#"{"code":200,"tweet":{"id":"20","text":"","author":{"screen_name":"a"}}}"#;
        assert_eq!(parse_x_post(empty, "20"), None);
    }

    #[test]
    fn a_recorded_fxtwitter_answer_is_mapped() {
        let json = include_str!("../tests/fixtures/fxtwitter_status.json");
        let post = parse_x_post(json, "2132533241047310417").expect("a post");
        let post = post.post;
        assert_eq!(post.author, "Clavicular");
        assert_eq!(post.handle, "clavicular");
        assert!(post.text.starts_with("Got an unexpected message"));
        assert!(post.text.ends_with("Long live Satoshi Nakamoto."));
        assert!(post.verified);
        assert_eq!(post.created, Some(1_797_270_519));
        assert_eq!(post.likes, Some(3236));
        assert_eq!(post.reposts, Some(106));
        assert_eq!(post.replies, Some(1307));
        assert_eq!(post.views, Some(399_953));
        assert_eq!(
            post.avatar.as_deref(),
            Some("https://pbs.twimg.com/profile_images/2123463159197425664/bq82pfOP_200x200.jpg")
        );
        assert!(post.media.is_empty());
    }

    #[test]
    fn web_pictures_have_a_place_in_the_store() {
        let source = |url| match web_image_request(url).source {
            MediaSource::Plain(uri) => uri,
            MediaSource::Encrypted(_) => panic!("not encrypted"),
        };
        let uri = source("https://example.org/a.png?x=1/2");
        assert!(uri.is_valid());
        assert_eq!(uri, source("https://example.org/a.png?x=1/2"));
        assert_ne!(uri, source("https://example.org/b.png"));
    }

    #[test]
    fn head_end_is_found_in_any_case() {
        assert!(head_ended(b"<meta>\n</HEAD><body>"));
        assert!(head_ended(b"</head >"));
        assert!(head_ended(b"</head\n>"));
        assert!(!head_ended(b"</headed>"));
        assert!(!head_ended(b"</head"));
        assert!(!head_ended(b"</head  "));
        assert!(!head_ended(b"</head extra>"));
        assert!(!head_ended(b"</head/other>"));
        assert!(!head_ended(b"<head><meta property=og:title>"));
    }

    #[test]
    fn head_end_can_span_any_chunk_boundary() {
        let page = b"<title>x</title></HeAd \n         \t>";
        for split in 0..page.len() {
            assert!(!head_ended(&page[..split]));
            assert!(head_ended_since(page, split));
        }
        assert!(!head_ended_since(page, page.len()));
    }

    #[test]
    fn video_links_and_hosts() {
        assert!(is_video_link("https://youtu.be/abc"));
        assert!(is_video_link("https://www.youtube.com/watch?v=abc"));
        assert!(!is_video_link("https://example.com/watch"));
        assert_eq!(display_host("https://www.youtube.com/x"), "youtube.com");
        assert_eq!(display_host("nonsense"), "nonsense");
    }
}

#[cfg(target_family = "wasm")]
use browser::fetch_linked;
#[cfg(target_family = "wasm")]
pub(crate) use browser::fetch_post_video;
#[cfg(target_family = "wasm")]
pub use browser::{fetch_music_preview, fetch_web_image};

#[cfg(target_family = "wasm")]
mod browser {
    use super::*;
    use wasm_bindgen::prelude::*;
    use web_sys::js_sys::{Array, Uint8Array};

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(catch, js_name = diddyPreview)]
        async fn preview(
            url: &str,
            accept: &str,
            limit: usize,
            timeout: u32,
        ) -> Result<Array, JsValue>;
    }

    pub(super) async fn get(
        url: &str,
        accept: &str,
        limit: usize,
        timeout: Duration,
    ) -> Result<(String, Vec<u8>)> {
        anyhow::ensure!(is_fetchable_link(url), "Only public links are read");
        let data = preview(url, accept, limit, timeout.as_millis() as u32)
            .await
            .map_err(|_| anyhow::anyhow!("Preview unavailable"))?;
        Ok((
            data.get(0).as_string().unwrap_or_default(),
            Uint8Array::new(&data.get(1)).to_vec(),
        ))
    }

    pub(super) async fn fetch_linked(url: &str) -> Result<Linked> {
        let (kind, body) = get(
            url,
            "text/html,application/xhtml+xml,image/*;q=0.8",
            MAX_PAGE_BYTES,
            PAGE_TIMEOUT,
        )
        .await?;
        if kind.starts_with("image/") {
            return Ok(Linked::Picture);
        }
        anyhow::ensure!(kind.contains("html"), "Not a web page");
        Ok(Linked::Page(String::from_utf8_lossy(&body).into_owned()))
    }

    pub(crate) async fn fetch_post_video(url: &str) -> Result<Vec<u8>> {
        const LIMIT: usize = 64 * 1024 * 1024;
        anyhow::ensure!(
            trusted_media_url(url, "video.twimg.com").is_some(),
            "Invalid video URL"
        );
        let (kind, body) = get(url, "video/*", LIMIT + 1, Duration::from_secs(60)).await?;
        anyhow::ensure!(
            kind.starts_with("video/") && body.len() <= LIMIT,
            "Invalid video"
        );
        Ok(body)
    }

    pub async fn fetch_web_image(url: &str) -> Result<Vec<u8>> {
        let (kind, body) = get(url, "image/*", MAX_IMAGE_BYTES + 1, PAGE_TIMEOUT).await?;
        anyhow::ensure!(
            kind.starts_with("image/") && body.len() <= MAX_IMAGE_BYTES,
            "Invalid image"
        );
        Ok(body)
    }

    pub async fn fetch_music_preview(url: &str) -> Result<Vec<u8>> {
        anyhow::ensure!(
            crate::music_card::preview_allowed(url),
            "Invalid music preview URL"
        );
        let (_, body) = get(url, "audio/*", MAX_PREVIEW_BYTES + 1, PAGE_TIMEOUT).await?;
        anyhow::ensure!(body.len() <= MAX_PREVIEW_BYTES, "Preview too large");
        Ok(body)
    }
}
