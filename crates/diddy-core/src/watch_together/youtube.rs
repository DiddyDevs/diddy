//! The host's side of YouTube: the embed URL of the official player, the
//! commands of its IFrame API and the quality choice of the settings. Reading
//! links and the player's messages is the watch together plugin's
//! (`diddy-watch-together`). The player itself is never changed; the page that
//! hosts the frame only forwards messages (see `server`).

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
