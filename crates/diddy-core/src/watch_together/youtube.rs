//! YouTube links, the embed URL of the official player and the messages of its IFrame API.
//! The player itself is never changed; we only talk to it through postMessage (the page that
//! hosts the frame forwards the messages, see `server`).

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Longest start offset we accept from a link (24 h), in seconds.
pub const MAX_START: f64 = 24.0 * 3600.0;

/// The privacy-enhanced embed host; youtube.com is accepted as message origin too.
pub const EMBED_ORIGIN: &str = "https://www.youtube-nocookie.com";
pub const PLAYER_ORIGINS: [&str; 3] = [
    EMBED_ORIGIN,
    "https://www.youtube.com",
    "https://youtube.com",
];

/// A YouTube video id: exactly 11 characters from the URL-safe base64 alphabet.
pub fn is_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoRef {
    pub video_id: String,
    /// Whole seconds.
    pub start: u32,
}

/// "90", "90s", "1m30s", "1h2m3s" (YouTube's `t=` / `start=` formats) in whole seconds.
pub fn parse_start_time(value: Option<&str>) -> u32 {
    let Some(value) = value else {
        return 0;
    };
    let text = value.trim().to_ascii_lowercase();
    let seconds = plain_seconds(&text).or_else(|| unit_seconds(&text));
    match seconds {
        Some(seconds) if seconds.is_finite() && seconds >= 0.0 => seconds.min(MAX_START) as u32,
        _ => 0,
    }
}

/// `^\d+(\.\d+)?s?$`
fn plain_seconds(text: &str) -> Option<f64> {
    let number = text.strip_suffix('s').unwrap_or(text);
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (number, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || fraction.is_some_and(|f| !digits(f)) {
        return None;
    }
    Some(number.parse::<f64>().ok()?.floor())
}

/// `^(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)?$`, not empty.
fn unit_seconds(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    let mut rest = text;
    let mut total = 0.0;
    let mut last = 0;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let unit = rest.as_bytes().get(digits)?;
        let (rank, factor) = match unit {
            b'h' => (1, 3600.0),
            b'm' => (2, 60.0),
            b's' => (3, 1.0),
            _ => return None,
        };
        if digits == 0 || rank <= last {
            return None;
        }
        total += rest[..digits].parse::<f64>().ok()? * factor;
        last = rank;
        rest = &rest[digits + 1..];
    }
    Some(total)
}

const PATH_ID_PREFIXES: [&str; 5] = ["shorts", "embed", "live", "v", "e"];

/// Reads a video id and an optional start time from what the user pasted: youtube.com/watch?v=,
/// youtu.be/, /shorts/, /embed/, /live/ (with or without scheme), or a bare 11-character id.
/// Anything else gives `None`.
pub fn parse_youtube_url(input: &str) -> Option<VideoRef> {
    let text = input.trim();
    if text.is_empty() || text.len() > 2048 {
        return None;
    }
    if is_video_id(text) {
        return Some(VideoRef {
            video_id: text.to_owned(),
            start: 0,
        });
    }
    let url = if has_scheme(text) {
        Url::parse(text)
    } else {
        Url::parse(&format!("https://{text}"))
    }
    .ok()?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = ["www.", "m.", "music."]
        .iter()
        .find_map(|prefix| host.strip_prefix(prefix))
        .unwrap_or(&host);
    let parts: Vec<&str> = url
        .path_segments()
        .map(|parts| parts.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    let param = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };

    let video_id = if host == "youtu.be" {
        parts.first().map(|id| (*id).to_owned())
    } else if host == "youtube.com" || host == "youtube-nocookie.com" {
        if parts.first() == Some(&"watch") {
            param("v")
        } else if parts.len() >= 2 && PATH_ID_PREFIXES.contains(&parts[0]) {
            Some(parts[1].to_owned())
        } else {
            None
        }
    } else {
        None
    }?;
    if !is_video_id(&video_id) {
        return None;
    }
    let hash_t = url.fragment().and_then(|fragment| {
        fragment
            .split('&')
            .find_map(|part| part.strip_prefix("t="))
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    });
    let start = parse_start_time(param("t").or_else(|| param("start")).or(hash_t).as_deref());
    Some(VideoRef { video_id, start })
}

/// `^[a-z][a-z0-9+.-]*://`
fn has_scheme(text: &str) -> bool {
    let Some((scheme, _)) = text.split_once("://") else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
}

/// The embed URL of the official player. `origin` lets the player answer our postMessage calls,
/// `widget_referrer` tells YouTube where it is embedded (some videos refuse embeds without it).
pub fn build_embed_url(video_id: &str, origin: &str, start: f64) -> Option<String> {
    if !is_video_id(video_id) {
        return None;
    }
    let mut url = Url::parse(&format!("{EMBED_ORIGIN}/embed/{video_id}")).ok()?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("enablejsapi", "1")
            .append_pair("playsinline", "1")
            .append_pair("rel", "0")
            .append_pair("iv_load_policy", "3");
        if !origin.is_empty() && origin != "null" {
            query
                .append_pair("origin", origin)
                .append_pair("widget_referrer", origin);
        }
        let from = start.floor();
        if from > 0.0 && from <= MAX_START {
            query.append_pair("start", &(from as u32).to_string());
        }
    }
    Some(url.into())
}

pub fn watch_url(video_id: &str) -> String {
    let mut url = Url::parse("https://www.youtube.com/watch").expect("a constant URL");
    url.query_pairs_mut().append_pair("v", video_id);
    url.into()
}

// --- IFrame API messages -----------------------------------------------------------------------

/// `onStateChange` values of the IFrame API.
pub mod player_state {
    pub const UNSTARTED: i32 = -1;
    pub const ENDED: i32 = 0;
    pub const PLAYING: i32 = 1;
    pub const PAUSED: i32 = 2;
    pub const BUFFERING: i32 = 3;
    pub const CUED: i32 = 5;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerInfo {
    pub current_time: Option<f64>,
    pub duration: Option<f64>,
    pub player_state: Option<i32>,
    pub playback_rate: Option<f64>,
    pub playback_quality: Option<String>,
    pub available_quality_levels: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerMessage {
    Ready,
    State(i32),
    Error(i32),
    Rate(f64),
    Quality(String),
    Info(PlayerInfo),
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|number| number.is_finite())
}

/// `^[a-z0-9_]{1,16}$`
fn is_quality(value: &str) -> bool {
    (1..=16).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn read_info(raw: Option<&Value>) -> PlayerInfo {
    let Some(raw) = raw.and_then(Value::as_object) else {
        return PlayerInfo::default();
    };
    PlayerInfo {
        current_time: finite(raw.get("currentTime")).filter(|t| *t >= 0.0),
        duration: finite(raw.get("duration")).filter(|d| *d >= 0.0),
        player_state: finite(raw.get("playerState")).map(|s| s as i32),
        playback_rate: finite(raw.get("playbackRate")).filter(|r| *r > 0.0),
        playback_quality: raw
            .get("playbackQuality")
            .and_then(Value::as_str)
            .filter(|q| is_quality(q))
            .map(str::to_owned),
        available_quality_levels: raw
            .get("availableQualityLevels")
            .and_then(Value::as_array)
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|q| is_quality(q))
                    .take(16)
                    .map(str::to_owned)
                    .collect()
            }),
    }
}

/// Reads one message the player posted to us (a JSON string); unknown messages give `None`.
pub fn parse_player_message(data: &str) -> Option<PlayerMessage> {
    if data.len() > 100_000 {
        return None;
    }
    let message: Value = serde_json::from_str(data).ok()?;
    let message = message.as_object()?;
    let info = message.get("info");
    match message.get("event")?.as_str()? {
        "onReady" => Some(PlayerMessage::Ready),
        "onStateChange" => Some(PlayerMessage::State(finite(info)? as i32)),
        "onError" => Some(PlayerMessage::Error(finite(info)? as i32)),
        "onPlaybackRateChange" => finite(info)
            .filter(|rate| *rate > 0.0)
            .map(PlayerMessage::Rate),
        "onPlaybackQualityChange" => info
            .and_then(Value::as_str)
            .filter(|q| is_quality(q))
            .map(|q| PlayerMessage::Quality(q.to_owned())),
        "initialDelivery" | "infoDelivery" => Some(PlayerMessage::Info(read_info(info))),
        _ => None,
    }
}

/// A command for the player, in the format the IFrame API uses.
pub fn player_command(func: &str, args: &[Value]) -> String {
    json!({"event": "command", "func": func, "args": args, "id": 1, "channel": "widget"})
        .to_string()
}

/// What the page posts until the frame answers, so that it starts sending events.
pub const LISTENING_MESSAGE: &str = r#"{"event":"listening","id":1,"channel":"widget"}"#;

/// The events we ask the player for once it is ready.
pub const LISTENED_EVENTS: [&str; 4] = [
    "onStateChange",
    "onError",
    "onPlaybackRateChange",
    "onPlaybackQualityChange",
];

/// Human text for the player's error codes.
pub fn player_error_text(code: i32) -> String {
    match code {
        2 => "This link does not point to a valid video.".into(),
        5 => "The player cannot play this video here.".into(),
        100 => "The video was removed or is private.".into(),
        101 | 150 => "The owner of this video does not allow playing it outside YouTube.".into(),
        152 | 153 => {
            "YouTube refused to play the video inside the app (embed configuration).".into()
        }
        _ => format!("YouTube could not play the video (error {code})."),
    }
}

/// Quality levels the user can ask for; YouTube treats the choice as a hint at most.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityChoice {
    Small,
    Medium,
    Large,
    #[serde(rename = "hd720")]
    Hd720,
    #[serde(rename = "hd1080")]
    Hd1080,
    Highres,
    /// Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    Auto,
}

impl QualityChoice {
    pub const ALL: [Self; 7] = [
        Self::Auto,
        Self::Small,
        Self::Medium,
        Self::Large,
        Self::Hd720,
        Self::Hd1080,
        Self::Highres,
    ];

    /// The name the IFrame API knows (`None` for Auto: nothing is asked for).
    pub fn api_name(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Small => Some("small"),
            Self::Medium => Some("medium"),
            Self::Large => Some("large"),
            Self::Hd720 => Some("hd720"),
            Self::Hd1080 => Some("hd1080"),
            Self::Highres => Some("highres"),
        }
    }

    pub fn label(self) -> &'static str {
        quality_label(self.api_name().unwrap_or("auto")).unwrap_or("Auto")
    }
}

/// The label of any quality name YouTube reports.
pub fn quality_label(name: &str) -> Option<&'static str> {
    Some(match name {
        "auto" => "Auto",
        "tiny" => "144p",
        "small" => "240p",
        "medium" => "360p",
        "large" => "480p",
        "hd720" => "720p",
        "hd1080" => "1080p",
        "hd1440" => "1440p",
        "hd2160" => "2160p",
        "highres" => "Highest",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "dQw4w9WgXcQ";

    fn parse(input: &str) -> Option<(String, u32)> {
        parse_youtube_url(input).map(|r| (r.video_id, r.start))
    }

    #[test]
    fn video_ids_have_eleven_url_safe_characters() {
        assert!(is_video_id(ID));
        assert!(is_video_id("a_b-c_d-e_f"));
        assert!(!is_video_id("short"));
        assert!(!is_video_id("dQw4w9WgXcQ1"));
        assert!(!is_video_id("dQw4w9WgXc!"));
        assert!(!is_video_id("dQw4w9WgXcé"));
    }

    #[test]
    fn start_times_come_in_youtubes_formats() {
        for (text, seconds) in [
            ("90", 90),
            ("90s", 90),
            ("1m30s", 90),
            ("1h2m3s", 3723),
            ("2m", 120),
            ("1H1M1S", 3661),
            (" 7 ", 7),
            ("12.9", 12),
            ("999999", 86_400),
            ("", 0),
            ("abc", 0),
            ("1m30", 0),
            ("30s1m", 0),
            ("1m1m", 0),
            ("-5", 0),
            ("m", 0),
        ] {
            assert_eq!(parse_start_time(Some(text)), seconds, "{text:?}");
        }
        assert_eq!(parse_start_time(None), 0);
    }

    #[test]
    fn the_usual_links_are_recognised() {
        let expected = Some((ID.to_owned(), 0));
        for link in [
            ID,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "youtube.com/watch?v=dQw4w9WgXcQ&list=PL1",
            "http://m.youtube.com/watch?feature=x&v=dQw4w9WgXcQ",
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ",
            "youtu.be/dQw4w9WgXcQ?si=abc",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
            "https://www.youtube.com/live/dQw4w9WgXcQ",
            "  https://youtu.be/dQw4w9WgXcQ  ",
        ] {
            assert_eq!(parse(link), expected, "{link}");
        }
    }

    #[test]
    fn a_start_time_is_read_from_the_link() {
        assert_eq!(
            parse("https://youtu.be/dQw4w9WgXcQ?t=90"),
            Some((ID.into(), 90))
        );
        assert_eq!(
            parse("https://youtu.be/dQw4w9WgXcQ?t=1m30s"),
            Some((ID.into(), 90))
        );
        assert_eq!(
            parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ&start=15"),
            Some((ID.into(), 15))
        );
        assert_eq!(
            parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ#t=45"),
            Some((ID.into(), 45))
        );
    }

    #[test]
    fn other_links_are_refused() {
        for link in [
            "",
            "   ",
            "hello",
            "https://example.com/watch?v=dQw4w9WgXcQ",
            "https://evilyoutube.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com.evil.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/channel/dQw4w9WgXcQ",
            "https://youtu.be/",
            "ftp://youtu.be/dQw4w9WgXcQ",
            "javascript://youtu.be/dQw4w9WgXcQ",
        ] {
            assert_eq!(parse(link), None, "{link}");
        }
        assert_eq!(parse(&format!("youtu.be/{}", "a".repeat(3000))), None);
    }

    #[test]
    fn the_embed_url_names_the_origin_and_the_start() {
        assert_eq!(
            build_embed_url(ID, "http://127.0.0.1:5000", 12.7).as_deref(),
            Some(
                "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?enablejsapi=1&playsinline=1\
                 &rel=0&iv_load_policy=3&origin=http%3A%2F%2F127.0.0.1%3A5000\
                 &widget_referrer=http%3A%2F%2F127.0.0.1%3A5000&start=12"
            )
        );
        let plain = build_embed_url(ID, "null", 0.4).unwrap();
        assert!(!plain.contains("origin") && !plain.contains("start"));
        assert!(build_embed_url("bad", "", 0.0).is_none());
        assert!(
            !build_embed_url(ID, "", MAX_START + 10.0)
                .unwrap()
                .contains("start")
        );
    }

    #[test]
    fn the_watch_url_points_to_youtube() {
        assert_eq!(watch_url(ID), "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    }

    #[test]
    fn player_messages_are_read() {
        assert_eq!(
            parse_player_message(r#"{"event":"onReady"}"#),
            Some(PlayerMessage::Ready)
        );
        assert_eq!(
            parse_player_message(r#"{"event":"onStateChange","info":1}"#),
            Some(PlayerMessage::State(1))
        );
        assert_eq!(
            parse_player_message(r#"{"event":"onStateChange","info":"1"}"#),
            None
        );
        assert_eq!(
            parse_player_message(r#"{"event":"onError","info":153}"#),
            Some(PlayerMessage::Error(153))
        );
        assert_eq!(
            parse_player_message(r#"{"event":"onPlaybackRateChange","info":1.5}"#),
            Some(PlayerMessage::Rate(1.5))
        );
        assert_eq!(
            parse_player_message(r#"{"event":"onPlaybackRateChange","info":0}"#),
            None
        );
        assert_eq!(
            parse_player_message(r#"{"event":"onPlaybackQualityChange","info":"hd720"}"#),
            Some(PlayerMessage::Quality("hd720".into()))
        );
        assert_eq!(
            parse_player_message(r#"{"event":"onPlaybackQualityChange","info":"HD 720"}"#),
            None
        );
        assert_eq!(parse_player_message(r#"{"event":"other"}"#), None);
        assert_eq!(parse_player_message("not json"), None);
        assert_eq!(parse_player_message("[1]"), None);
        assert_eq!(parse_player_message(&" ".repeat(100_001)), None);
    }

    #[test]
    fn info_deliveries_keep_only_valid_values() {
        let data = r#"{"event":"infoDelivery","info":{"currentTime":12.5,"duration":-1,
            "playerState":2,"playbackRate":0,"playbackQuality":"large",
            "availableQualityLevels":["hd720","bad level",5,"large"]}}"#;
        assert_eq!(
            parse_player_message(data),
            Some(PlayerMessage::Info(PlayerInfo {
                current_time: Some(12.5),
                duration: None,
                player_state: Some(2),
                playback_rate: None,
                playback_quality: Some("large".into()),
                available_quality_levels: Some(vec!["hd720".into(), "large".into()]),
            }))
        );
        assert_eq!(
            parse_player_message(r#"{"event":"initialDelivery","info":null}"#),
            Some(PlayerMessage::Info(PlayerInfo::default()))
        );
        let many: Vec<String> = (0..40).map(|i| format!("q{i}")).collect();
        let data = json!({"event":"infoDelivery","info":{"availableQualityLevels":many}});
        let Some(PlayerMessage::Info(info)) = parse_player_message(&data.to_string()) else {
            panic!("not info");
        };
        assert_eq!(info.available_quality_levels.unwrap().len(), 16);
    }

    #[test]
    fn commands_use_the_iframe_api_format() {
        let command: Value =
            serde_json::from_str(&player_command("seekTo", &[json!(5.5), json!(true)])).unwrap();
        assert_eq!(
            command,
            json!({"event":"command","func":"seekTo","args":[5.5,true],"id":1,"channel":"widget"})
        );
        assert_eq!(
            serde_json::from_str::<Value>(LISTENING_MESSAGE).unwrap(),
            json!({"event":"listening","id":1,"channel":"widget"})
        );
    }

    #[test]
    fn every_error_has_a_text() {
        assert!(player_error_text(100).contains("removed"));
        assert!(player_error_text(150).contains("outside YouTube"));
        assert_eq!(player_error_text(101), player_error_text(150));
        assert!(player_error_text(153).contains("embed"));
        assert!(player_error_text(7).contains("error 7"));
    }

    #[test]
    fn qualities_have_labels_and_api_names() {
        assert_eq!(QualityChoice::default(), QualityChoice::Auto);
        assert_eq!(QualityChoice::Auto.api_name(), None);
        assert_eq!(QualityChoice::Hd1080.label(), "1080p");
        assert_eq!(QualityChoice::Highres.label(), "Highest");
        assert_eq!(QualityChoice::Auto.label(), "Auto");
        for choice in QualityChoice::ALL {
            let json = serde_json::to_string(&choice).unwrap();
            assert_eq!(
                serde_json::from_str::<QualityChoice>(&json).unwrap(),
                choice
            );
            if let Some(name) = choice.api_name() {
                assert_eq!(json, format!("\"{name}\""));
            }
        }
        assert_eq!(
            serde_json::from_str::<QualityChoice>("\"8k\"").unwrap(),
            QualityChoice::Auto
        );
        assert_eq!(quality_label("tiny"), Some("144p"));
        assert_eq!(quality_label("nope"), None);
    }
}
