//! Classify before consulting either cache. A reserved host or post-shaped
//! path never falls through to Open Graph, even on a failed lookup.
use super::{
    POST_HOSTS, SocialPost, SocialPostContent, SocialPostMedia, Url, Value, is_digits, media_url,
    parse_x_post, trimmed, x_post_id,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Embeds {
    pub web: bool,
    pub x: bool,
    pub bluesky: bool,
    pub mastodon: bool,
    pub youtube: bool,
    pub tiktok: bool,
    pub instagram: bool,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Source {
    Web,
    X,
    Bluesky,
    Mastodon,
    YouTube,
    TikTok,
    Instagram,
    Blocked,
}
const INSTANCES: &[&str] = &[
    "mastodon.social",
    "mastodon.online",
    "fosstodon.org",
    "hachyderm.io",
    "infosec.exchange",
    "mstdn.social",
];
fn domain(host: &str, suffix: &str) -> bool {
    host == suffix || host.strip_suffix(suffix).is_some_and(|p| p.ends_with('.'))
}
impl Source {
    pub(super) fn of(url: &Url) -> Self {
        let h = url.host_str().unwrap_or_default().trim_end_matches('.');
        let any = |names: &[&str]| names.iter().any(|name| domain(h, name));
        let path = url.path();
        if any(&POST_HOSTS) || any(&["twimg.com", "t.co"]) {
            Self::X
        } else if any(&["bsky.app", "bsky.social", "bsky.network", "bsky.xyz"]) {
            Self::Bluesky
        } else if any(&[
            "youtube.com",
            "youtu.be",
            "youtube-nocookie.com",
            "ytimg.com",
            "googlevideo.com",
        ]) {
            Self::YouTube
        } else if any(&["tiktok.com", "tiktokcdn.com", "tiktokv.com"]) {
            Self::TikTok
        } else if any(&[
            "instagram.com",
            "instagr.am",
            "cdninstagram.com",
            "facebook.com",
            "fbcdn.net",
            "meta.com",
        ]) {
            Self::Instagram
        } else if any(INSTANCES) {
            Self::Mastodon
        } else if path.starts_with("/@")
            || path.starts_with("/users/")
            || path.starts_with("/web/statuses/")
            || path.starts_with("/api/v1/statuses/")
        {
            Self::Blocked
        } else {
            Self::Web
        }
    }
    fn allowed(self, p: Embeds) -> bool {
        match self {
            Self::Web => p.web,
            Self::X => p.x,
            Self::YouTube => p.youtube,
            Self::Mastodon => p.mastodon,
            Self::Bluesky => p.bluesky,
            Self::TikTok => p.tiktok,
            Self::Instagram => p.instagram,
            Self::Blocked => false,
        }
    }
}

impl Embeds {
    pub fn permits(self, raw: &str) -> bool {
        self.any()
            && Url::parse(raw)
                .is_ok_and(|url| super::allowed_url(&url) && Source::of(&url).allowed(self))
    }
    pub fn any(self) -> bool {
        self != Self::default()
    }
}

/// Only SettingsStore owns the strong reference. A change drops it, so
/// queued work cannot regain permission even if the user switches back.
#[derive(Clone, Debug)]
pub struct Consent {
    embeds: Embeds,
    generation: std::sync::Weak<()>,
}
impl Consent {
    pub fn new(embeds: Embeds, generation: &std::sync::Arc<()>) -> Self {
        Self {
            embeds,
            generation: std::sync::Arc::downgrade(generation),
        }
    }
    pub fn current(&self) -> bool {
        self.generation.upgrade().is_some()
    }
    pub fn permits(&self, url: &str) -> bool {
        self.current() && self.embeds.permits(url)
    }
}

impl SocialPostContent {
    pub fn byline(&self) -> String {
        if self.handle.is_empty() {
            self.platform.into()
        } else {
            format!("@{}", self.handle)
        }
    }
}
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
pub(super) struct Request {
    pub endpoint: Option<Url>,
    source: Source,
    id: String,
    link: String,
}
impl Request {
    pub fn new(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let h = url.host_str()?;
        let path = url
            .path()
            .trim_end_matches('/')
            .strip_prefix('/')?
            .split('/')
            .collect::<Vec<_>>();
        let source = Source::of(url);
        let (id, link, endpoint) = match source {
            Source::X => {
                let id = x_post_id(url.as_str())?;
                let api = format!("https://api.fxtwitter.com/status/{id}");
                (id, String::new(), Some(api))
            }
            Source::YouTube => {
                let id = match (h, path.as_slice()) {
                    ("youtu.be", [id]) => id.to_string(),
                    (
                        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com",
                        ["watch"],
                    ) => url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned(),
                    (
                        "youtube.com"
                        | "www.youtube.com"
                        | "m.youtube.com"
                        | "www.youtube-nocookie.com",
                        ["shorts" | "embed" | "live", id],
                    ) => id.to_string(),
                    _ => return None,
                };
                if !token(&id) || id.len() != 11 {
                    return None;
                }
                let link = format!("https://www.youtube.com/watch?v={id}");
                (id, link, Some("https://www.youtube.com/oembed".into()))
            }
            Source::TikTok => {
                let [user, "video", id] = path.as_slice() else {
                    return None;
                };
                if !matches!(h, "www.tiktok.com" | "tiktok.com")
                    || !is_digits(id, 24)
                    || !token(&user.strip_prefix('@')?.replace('.', ""))
                {
                    return None;
                }
                (
                    id.to_string(),
                    format!("https://www.tiktok.com/{user}/video/{id}"),
                    Some("https://www.tiktok.com/oembed".into()),
                )
            }
            Source::Instagram => {
                let [kind @ ("p" | "reel" | "tv"), id] = path.as_slice() else {
                    return None;
                };
                if !matches!(h, "instagram.com" | "www.instagram.com") || !token(id) {
                    return None;
                }
                (
                    id.to_string(),
                    format!("https://www.instagram.com/{kind}/{id}/"),
                    None,
                )
            }
            Source::Mastodon => {
                let [user, id] = path.as_slice() else {
                    return None;
                };
                if !INSTANCES.contains(&h) || !token(user.strip_prefix('@')?) || !is_digits(id, 24)
                {
                    return None;
                }
                (
                    id.to_string(),
                    format!("https://{h}/{user}/{id}"),
                    Some(format!("https://{h}/api/v1/statuses/{id}")),
                )
            }
            Source::Bluesky => {
                let ["profile", actor, "post", id] = path.as_slice() else {
                    return None;
                };
                if h != "bsky.app"
                    || !token(id)
                    || actor.len() > 253
                    || !actor.split(['.', ':']).all(token)
                {
                    return None;
                }
                let mut api =
                    Url::parse("https://public.api.bsky.app/xrpc/app.bsky.feed.getPostThread")
                        .ok()?;
                api.query_pairs_mut()
                    .append_pair("uri", &format!("at://{actor}/app.bsky.feed.post/{id}"))
                    .append_pair("depth", "0")
                    .append_pair("parentHeight", "0");
                (
                    id.to_string(),
                    format!("https://bsky.app/profile/{actor}/post/{id}"),
                    Some(api.to_string()),
                )
            }
            _ => return None,
        };
        let endpoint = if let Some(api) = endpoint {
            let mut api = Url::parse(&api).ok()?;
            if matches!(source, Source::YouTube | Source::TikTok) {
                api.query_pairs_mut()
                    .append_pair("url", &link)
                    .append_pair("format", "json");
            }
            Some(api)
        } else {
            None
        };
        Some(Self {
            source,
            id,
            link,
            endpoint,
        })
    }
    pub fn parse(&self, body: &[u8]) -> Option<SocialPost> {
        if self.source == Source::X {
            return parse_x_post(std::str::from_utf8(body).ok()?, &self.id);
        }
        let v: Value = if self.endpoint.is_none() {
            Value::Null
        } else {
            serde_json::from_slice(body).ok()?
        };
        let mut media = vec![];
        let mut handle = String::new();
        let (platform, author, text) = match self.source {
            Source::Instagram => ("Instagram", "Instagram".into(), self.link.clone()),
            Source::YouTube | Source::TikTok => {
                let youtube = self.source == Source::YouTube;
                if youtube
                    && let Some(url) = media_url(v.get("thumbnail_url"), "i.ytimg.com")
                    && Url::parse(&url)
                        .ok()?
                        .path()
                        .starts_with(&format!("/vi/{}/", self.id))
                {
                    media.push(SocialPostMedia::Thumbnail {
                        url,
                        link: self.link.clone(),
                    });
                }
                (
                    if youtube { "YouTube" } else { "TikTok" },
                    trimmed(v.get("author_name"), 100),
                    trimmed(v.get("title"), 1000),
                )
            }
            Source::Bluesky => {
                let p = &v["thread"]["post"];
                if p["uri"].as_str()?.rsplit('/').next()? != self.id
                    || [
                        &p["labels"],
                        &p["author"]["labels"],
                        &p["record"]["labels"]["values"],
                    ]
                    .iter()
                    .any(|a| a.as_array().is_some_and(|v| !v.is_empty()))
                {
                    return None;
                }
                handle = trimmed(p["author"].get("handle"), 253);
                if let Some(images) = p["embed"]["images"].as_array() {
                    for picture in images.iter().take(4) {
                        if let Some(url) = media_url(picture.get("thumb"), "cdn.bsky.app")
                            && url.starts_with("https://cdn.bsky.app/img/feed_thumbnail/plain/")
                        {
                            media.push(SocialPostMedia::Photo {
                                url,
                                alt: trimmed(picture.get("alt"), 1000),
                            });
                        }
                    }
                }
                (
                    "Bluesky",
                    trimmed(p["author"].get("displayName"), 100),
                    trimmed(p["record"].get("text"), 3000),
                )
            }
            Source::Mastodon => {
                if v["id"] != self.id
                    || v["visibility"] != "public"
                    || v["sensitive"] != false
                    || v["spoiler_text"] != ""
                    || !v["reblog"].is_null()
                {
                    return None;
                }
                handle = trimmed(v["account"].get("acct"), 253);
                let mut inside = false;
                let mut plain = String::new();
                for c in v["content"].as_str()?.chars() {
                    match c {
                        '<' => inside = true,
                        '>' => {
                            inside = false;
                            plain.push(' ');
                        }
                        _ if !inside => plain.push(c),
                        _ => {}
                    }
                }
                (
                    "Mastodon",
                    trimmed(v["account"].get("display_name"), 100),
                    super::decode_entities(&plain)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(5000)
                        .collect(),
                )
            }
            _ => return None,
        };
        let author = if author.is_empty() {
            handle.clone()
        } else {
            author
        };
        if author.is_empty() || (text.is_empty() && media.is_empty()) {
            return None;
        }
        Some(SocialPost {
            post: SocialPostContent {
                platform,
                link: self.link.clone(),
                id: self.id.clone(),
                author,
                handle,
                text,
                media,
                avatar: None,
                verified: false,
                created: None,
                replies: None,
                reposts: None,
                likes: None,
                views: None,
            },
            quote: None,
        })
    }
}

#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use serde_json::json;
    fn request(s: &str) -> Request {
        Request::new(&Url::parse(s).unwrap()).unwrap()
    }
    #[test]
    fn old_room_switches_never_grant_consent() {
        let mut settings: Settings =
            serde_json::from_value(json!({"url_preview":true,"url_preview_encrypted":true}))
                .unwrap();
        assert!(!settings.embeds.any());
        settings.embeds.youtube = true;
        let saved: Settings =
            serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert_eq!(saved.embeds, settings.embeds);
        assert!(!crate::settings_sync::synced_values(&settings).contains_key("embeds"));
    }
    #[test]
    fn providers_are_independent_even_with_web_previews() {
        let links = [
            "https://example.org/",
            "https://x.com/u/status/1",
            "https://bsky.app/profile/a.test/post/key",
            "https://mastodon.social/@a/1",
            "https://youtu.be/abcd1234XYZ",
            "https://www.tiktok.com/@a/video/1",
            "https://instagram.com/p/abc/",
        ];
        for (i, key) in [
            "web",
            "x",
            "bluesky",
            "mastodon",
            "youtube",
            "tiktok",
            "instagram",
        ]
        .iter()
        .enumerate()
        {
            let p: Embeds = serde_json::from_value(json!({(*key):true})).unwrap();
            for (j, link) in links.iter().enumerate() {
                assert_eq!(p.permits(link), i == j, "{key} {link}");
                assert!(!Embeds::default().permits(link));
            }
        }
        let web = Embeds {
            web: true,
            ..Default::default()
        };
        for url in [
            "https://user:pass@example.org/page",
            "https://api.fxtwitter.com/status/1",
            "https://x.com./",
            "https://www.youtube.com/bad",
            "https://vm.tiktok.com/foo",
            "https://unknown.example/@user/5",
            "https://i.ytimg.com/vi/abc/0.jpg",
            "https://pbs.twimg.com/foo",
        ] {
            assert!(!web.permits(url));
            assert!(super::super::absolute_http(url, "https://other.example/").is_none());
        }
    }
    #[test]
    fn youtube_strips_tracking_and_ignores_foreign_media_and_player_html() {
        for link in [
            "https://youtu.be/abcd1234XYZ?si=secret",
            "https://www.youtube.com/watch?v=abcd1234XYZ&list=secret",
            "https://youtube.com/shorts/abcd1234XYZ#secret",
        ] {
            let r = request(link);
            assert!(!r.endpoint.as_ref().unwrap().as_str().contains("secret"));
            let mut data = json!({"author_name":"Channel","title":"Video","html":"<script>","thumbnail_url":"https://i.ytimg.com/vi/abcd1234XYZ/hqdefault.jpg"});
            let parse = |v: &Value| r.parse(v.to_string().as_bytes()).unwrap().post;
            assert_eq!(parse(&data).media.len(), 1);
            data["thumbnail_url"] = json!("https://tracker.example/1");
            assert!(parse(&data).media.is_empty());
            assert_eq!(parse(&data).text, "Video");
        }
    }
    #[test]
    fn only_public_unlabelled_text_is_shown() {
        let r = request("https://mastodon.social/@alice/42");
        let mut status = json!({"id":"42","visibility":"public","sensitive":false,"spoiler_text":"","content":"<p>A &amp; B</p><img src='https://tracker.example'>","account":{"acct":"alice"}});
        assert_eq!(
            r.parse(status.to_string().as_bytes()).unwrap().post.text,
            "A & B"
        );
        for (key, value) in [
            ("sensitive", json!(true)),
            ("spoiler_text", json!("warning")),
            ("visibility", json!("private")),
        ] {
            let mut copy = status.clone();
            copy[key] = value;
            assert!(r.parse(copy.to_string().as_bytes()).is_none());
        }
        let b = request("https://bsky.app/profile/a.test/post/key");
        status = json!({"thread":{"post":{"uri":"at://did:plc:a/app.bsky.feed.post/key","author":{"handle":"a.test"},"record":{"text":"Hello"}}}});
        assert_eq!(
            b.parse(status.to_string().as_bytes()).unwrap().post.text,
            "Hello"
        );
        status["thread"]["post"]["embed"] = json!({"images":[{"thumb":"https://cdn.bsky.app/img/feed_thumbnail/plain/did:plc:a/cid@jpeg"},{"thumb":"https://example.com/track"}]});
        assert_eq!(
            b.parse(status.to_string().as_bytes())
                .unwrap()
                .post
                .media
                .len(),
            1
        );
        status["thread"]["post"]["labels"] = json!([{"val":"porn"}]);
        assert!(b.parse(status.to_string().as_bytes()).is_none());
        assert!(request("https://x.com/a/status/42").parse(br#"{"code":200,"tweet":{"id":"42","possibly_sensitive":true,"text":"hide","author":{"screen_name":"a"}}}"#).is_none());
    }
    #[test]
    fn short_video_links_use_only_canonical_fields() {
        let r = request("https://www.tiktok.com/@alice/video/123?tracking=secret");
        assert!(!r.endpoint.as_ref().unwrap().as_str().contains("secret"));
        assert_eq!(
            r.parse(br#"{"author_name":"Alice","title":"Video","html":"<iframe>"}"#)
                .unwrap()
                .post
                .text,
            "Video"
        );
        let r = request("https://instagram.com/reel/abc/?igsh=secret");
        assert!(r.endpoint.is_none());
        assert_eq!(
            r.parse(&[]).unwrap().post.link,
            "https://www.instagram.com/reel/abc/"
        );
        for bad in [
            "https://evil.example/@a/123",
            "https://user@youtube.com/watch?v=abcd1234XYZ",
            "https://youtu.be/short",
            "https://bsky.app/profile/a/post/%2f",
            "https://vm.tiktok.com/123",
            "https://instagram.com:444/p/a",
        ] {
            assert!(Request::new(&Url::parse(bad).unwrap()).is_none(), "{bad}");
        }
    }
}

/// Only the validated ID enters the player. Never use provider HTML or
/// forward a message's query string, account name or timestamp.
pub fn player_url(raw: &str) -> Option<String> {
    let request = Request::new(&Url::parse(raw).ok()?)?;
    let id = request.id;
    match request.source {
        Source::YouTube => Some(format!(
            "https://www.youtube-nocookie.com/embed/{id}?autoplay=1&controls=1&playsinline=1"
        )),
        Source::TikTok => Some(format!(
            "https://www.tiktok.com/player/v1/{id}?autoplay=1&controls=1"
        )),
        _ => None,
    }
}

#[test]
fn players_accept_only_canonical_video_ids() {
    assert_eq!(
        player_url("https://youtu.be/M7lc1UVf-VE?origin=attacker").unwrap(),
        "https://www.youtube-nocookie.com/embed/M7lc1UVf-VE?autoplay=1&controls=1&playsinline=1"
    );
    assert_eq!(
        player_url("https://www.tiktok.com/@a/video/12345?share=secret").unwrap(),
        "https://www.tiktok.com/player/v1/12345?autoplay=1&controls=1"
    );
    for url in [
        "https://youtube.com.evil/embed/M7lc1UVf-VE",
        "https://youtube.com/watch?v=M7lc1UVf-V%22",
        "https://tiktok.com/@a/video/12%2f3",
        "https://x.com/a/status/123",
    ] {
        assert_eq!(player_url(url), None);
    }
}
