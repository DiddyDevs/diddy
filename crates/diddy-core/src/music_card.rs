//! Music cards: a song shared from Apple Music or Spotify (the iOS share
//! sheet), drawn like iMessage's lyrics card. A normal text message carries
//! the plain text for every other client and the card in
//! `content["app.diddy.music"]`. Same rules as the previous client
//! (`cinny/src/app/plugins/musicCard.ts`).
//!
//! Untrusted input: strings are cut, the artwork only as `mxc://`, links only
//! https, and the preview audio only from the services' audio hosts.

use reqwest::Url;
use serde_json::Value;

use crate::bot_card::{is_dropped_control, is_mxc};

/// The key of the card in a message's content.
pub const MUSIC_KEY: &str = "app.diddy.music";
/// Most lyrics lines shown.
pub const MUSIC_MAX_LINES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicService {
    Apple,
    Spotify,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MusicCard {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// The song on the service (https).
    pub url: String,
    /// `mxc://` cover.
    pub artwork: Option<String>,
    /// A short audio preview on the service's audio host.
    pub preview: Option<String>,
    pub lyrics: Vec<String>,
    /// Where the first line starts in the song, in seconds.
    pub time: Option<f64>,
    pub service: MusicService,
}

fn text(value: Option<&Value>, max: usize) -> Option<String> {
    let clean: String = value?
        .as_str()?
        .chars()
        .filter(|c| !is_dropped_control(*c))
        .collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.chars().take(max).collect())
}

fn https_url(raw: &str) -> Option<Url> {
    if raw.len() > 2000 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https" && url.host_str().is_some_and(|h| !h.is_empty())).then_some(url)
}

/// Preview audio is only loaded from Apple's or Spotify's audio hosts.
pub fn preview_allowed(raw: &str) -> bool {
    let Some(url) = https_url(raw) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    host.ends_with(".itunes.apple.com") || host.ends_with(".mzstatic.com") || host == "p.scdn.co"
}

/// The card of a message content, or `None` when there is none or it is not
/// valid (the message then shows its `body`).
pub fn parse_music_card(content: &Value) -> Option<MusicCard> {
    let raw = content.get(MUSIC_KEY)?.as_object()?;
    if raw.get("v").and_then(Value::as_f64) != Some(1.) {
        return None;
    }
    let title = text(raw.get("title"), 200)?;
    let url = https_url(raw.get("url")?.as_str()?)?;
    let lyrics = raw
        .get("lyrics")
        .and_then(Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| text(Some(line), 200))
                .take(MUSIC_MAX_LINES)
                .collect()
        })
        .unwrap_or_default();
    let time = raw
        .get("time")
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && *t >= 0. && *t < 86_400.);
    let preview = raw
        .get("preview")
        .and_then(Value::as_str)
        .filter(|p| preview_allowed(p))
        .map(ToOwned::to_owned);
    let artwork = raw
        .get("artwork")
        .and_then(Value::as_str)
        .filter(|a| is_mxc(a))
        .map(ToOwned::to_owned);
    let service = match raw.get("service").and_then(Value::as_str) {
        Some("apple") => MusicService::Apple,
        Some("spotify") => MusicService::Spotify,
        _ => MusicService::Other,
    };
    Some(MusicCard {
        title,
        artist: text(raw.get("artist"), 200),
        album: text(raw.get("album"), 200),
        url: url.to_string(),
        artwork,
        preview,
        lyrics,
        time,
        service,
    })
}

/// `1:05`, the time a lyrics line starts.
pub fn music_clock(seconds: f64) -> String {
    let whole = if seconds.is_finite() {
        seconds.max(0.).floor() as u64
    } else {
        0
    };
    format!("{}:{:02}", whole / 60, whole % 60)
}

/// The service line of the card: "Music" after the Apple logo, "Spotify",
/// or the link's host.
pub fn service_label(card: &MusicCard) -> String {
    match card.service {
        MusicService::Apple => "Music".to_owned(),
        MusicService::Spotify => "Spotify".to_owned(),
        MusicService::Other => Url::parse(&card.url)
            .ok()
            .and_then(|u| u.host_str().map(ToOwned::to_owned))
            .unwrap_or_default(),
    }
}

/// The file type hint for decoding a preview: Apple sends m4a (AAC), Spotify
/// mp3.
pub fn preview_extension(url: &str) -> &'static str {
    let path = Url::parse(url)
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_default();
    if path.ends_with(".mp3") || url.contains("scdn.co") {
        "mp3"
    } else {
        "m4a"
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn content(card: Value) -> Value {
        json!({"msgtype": "m.text", "body": "x", MUSIC_KEY: card})
    }

    #[test]
    fn a_shared_song_parses() {
        let card = parse_music_card(&content(json!({
            "v": 1,
            "title": "Song",
            "artist": "Band",
            "url": "https://music.apple.com/de/album/x?i=1",
            "artwork": "mxc://a.b/c",
            "preview": "https://audio-ssl.itunes.apple.com/p.m4a",
            "lyrics": ["one", "", "two", 3],
            "time": 65.5,
            "service": "apple",
        })))
        .expect("a card");
        assert_eq!(card.title, "Song");
        assert_eq!(card.lyrics, ["one", "two"]);
        assert_eq!(card.service, MusicService::Apple);
        assert_eq!(card.artwork.as_deref(), Some("mxc://a.b/c"));
        assert!(card.preview.is_some());
        assert_eq!(music_clock(card.time.unwrap_or_default()), "1:05");
        assert_eq!(service_label(&card), "Music");
    }

    #[test]
    fn untrusted_fields_are_dropped() {
        assert_eq!(
            parse_music_card(&content(
                json!({"v": 1, "title": "S", "url": "http://x.y/z"})
            )),
            None
        );
        assert_eq!(
            parse_music_card(&content(
                json!({"v": 2, "title": "S", "url": "https://x.y/z"})
            )),
            None
        );
        let card = parse_music_card(&content(json!({
            "v": 1,
            "title": "S",
            "url": "https://open.example/track",
            "artwork": "https://x.y/a.png",
            "preview": "https://evil.example/p.mp3",
            "lyrics": vec!["l"; 20],
            "time": 90_000,
            "service": "tidal",
        })))
        .expect("a card");
        assert_eq!(card.artwork, None);
        assert_eq!(card.preview, None);
        assert_eq!(card.lyrics.len(), MUSIC_MAX_LINES);
        assert_eq!(card.time, None);
        assert_eq!(card.service, MusicService::Other);
        assert_eq!(service_label(&card), "open.example");
    }

    #[test]
    fn previews_come_only_from_the_services() {
        assert!(preview_allowed("https://audio-ssl.itunes.apple.com/a.m4a"));
        assert!(preview_allowed("https://x.mzstatic.com/a.m4a"));
        assert!(preview_allowed("https://p.scdn.co/mp3-preview/abc"));
        assert!(!preview_allowed("http://p.scdn.co/mp3-preview/abc"));
        assert!(!preview_allowed("https://evilmzstatic.com/a.m4a"));
        assert_eq!(
            preview_extension("https://p.scdn.co/mp3-preview/abc"),
            "mp3"
        );
        assert_eq!(preview_extension("https://x.mzstatic.com/a.m4a"), "m4a");
    }
}
