//! The plugin's page (`set-page`): `player.html` hosts YouTube's official embedded player and
//! forwards messages both ways; the player itself is never changed. Here is what the page is
//! told: the embed URL of a video and the commands of the IFrame API, as JSON texts
//! (`page-post`). What the player says comes back as it is (see `youtube::parse_player_message`).

use serde::Serialize;
use serde_json::{Value, json};
use url::Url;

use crate::player::PlayerCommand;
use crate::texts::Texts;
use crate::youtube::{MAX_START, is_video_id};

/// The page's document.
pub const PAGE: &str = include_str!("page/player.html");

/// The privacy-enhanced embed host, the one site the page embeds (the manifest's `frame-hosts`).
pub const EMBED_HOST: &str = "www.youtube-nocookie.com";

/// What the page posts until the frame answers, so that it starts sending events.
#[cfg(test)]
const LISTENING_MESSAGE: &str = r#"{"event":"listening","id":1,"channel":"widget"}"#;

/// The events we ask the player for once it is ready.
pub const LISTENED_EVENTS: [&str; 4] = [
    "onStateChange",
    "onError",
    "onPlaybackRateChange",
    "onPlaybackQualityChange",
];

/// The embed URL of the official player. `origin` (the page's) lets the player answer our
/// postMessage calls, `widget_referrer` tells YouTube where it is embedded (some videos refuse
/// embeds without it).
pub fn build_embed_url(video_id: &str, origin: &str, start: f64) -> Option<String> {
    if !is_video_id(video_id) {
        return None;
    }
    let mut url = Url::parse(&format!("https://{EMBED_HOST}/embed/{video_id}")).ok()?;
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

/// The video on YouTube itself.
pub fn watch_url(video_id: &str) -> String {
    let mut url = Url::parse("https://www.youtube.com/watch").expect("a constant URL");
    url.query_pairs_mut().append_pair("v", video_id);
    url.into()
}

/// A command for the player, in the format the IFrame API uses.
pub fn api_command(func: &str, args: &[Value]) -> String {
    json!({"event": "command", "func": func, "args": args, "id": 1, "channel": "widget"})
        .to_string()
}

/// A command as the page reads it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum PageCommand {
    Load {
        embed_url: String,
        watch_url: String,
    },
    Unload,
    Post {
        message: String,
    },
    Error {
        text: String,
    },
    ClearError,
    Texts {
        lang: &'static str,
        title: &'static str,
        gate: &'static str,
        open: &'static str,
    },
}

fn post(func: &str, args: &[Value]) -> PageCommand {
    PageCommand::Post {
        message: api_command(func, args),
    }
}

/// What the page is sent for `command`. `origin` is the page's (from `connected`), which the
/// embedded player needs to answer; a video id that is none loads nothing. `texts` words what
/// the page shows.
pub fn page_messages(command: &PlayerCommand, origin: &str, texts: &Texts) -> Vec<String> {
    let commands = match command {
        PlayerCommand::Load { video_id, start } => build_embed_url(video_id, origin, *start)
            .map(|embed_url| PageCommand::Load {
                embed_url,
                watch_url: watch_url(video_id),
            })
            .into_iter()
            .collect(),
        PlayerCommand::Unload => vec![PageCommand::Unload],
        PlayerCommand::Listen => LISTENED_EVENTS
            .iter()
            .map(|name| post("addEventListener", &[json!(name)]))
            .collect(),
        PlayerCommand::Play => vec![post("playVideo", &[])],
        PlayerCommand::Pause => vec![post("pauseVideo", &[])],
        PlayerCommand::SeekTo(seconds) => vec![post("seekTo", &[json!(seconds), json!(true)])],
        PlayerCommand::SetRate(rate) => vec![post("setPlaybackRate", &[json!(rate)])],
        PlayerCommand::SetVolume(volume) => vec![post("setVolume", &[json!(volume)])],
        PlayerCommand::Mute => vec![post("mute", &[])],
        PlayerCommand::Unmute => vec![post("unMute", &[])],
        PlayerCommand::SetQuality(quality) => {
            vec![post("setPlaybackQuality", &[json!(quality)])]
        }
        PlayerCommand::ShowError(code) => vec![PageCommand::Error {
            text: texts.player_error(*code),
        }],
        PlayerCommand::ClearError => vec![PageCommand::ClearError],
        PlayerCommand::Texts => vec![PageCommand::Texts {
            lang: texts.tag,
            title: texts.watch_together,
            gate: texts.gate,
            open: texts.open_on_youtube,
        }],
    };
    commands
        .into_iter()
        .filter_map(|command| serde_json::to_string(&command).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "dQw4w9WgXcQ";

    #[test]
    fn the_page_knows_the_listening_message_and_diddy_js() {
        // The page is not generated, so its copy of the handshake is checked here.
        assert!(PAGE.contains(LISTENING_MESSAGE));
        assert!(PAGE.contains(r#"<script src="diddy.js">"#));
        assert!(PAGE.contains("diddy.listen") && PAGE.contains("diddy.send"));
        assert!(PAGE.contains(r#"case "texts":"#));
        assert!(PAGE.contains(&format!("https://{EMBED_HOST}")));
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

    fn sent(command: &PlayerCommand) -> Vec<Value> {
        page_messages(command, "http://127.0.0.1:1", crate::texts::texts("en"))
            .iter()
            .map(|text| serde_json::from_str(text).unwrap())
            .collect()
    }

    #[test]
    fn commands_map_to_the_iframe_api() {
        let posted = |command: &PlayerCommand| -> Vec<Value> {
            sent(command)
                .into_iter()
                .map(|c| {
                    assert_eq!(c["cmd"], "post", "{c}");
                    serde_json::from_str(c["message"].as_str().unwrap()).unwrap()
                })
                .collect()
        };
        let call = |func: &str, args: Value| json!({"event":"command","func":func,"args":args,"id":1,"channel":"widget"});
        assert_eq!(posted(&PlayerCommand::Play), [call("playVideo", json!([]))]);
        assert_eq!(
            posted(&PlayerCommand::Pause),
            [call("pauseVideo", json!([]))]
        );
        assert_eq!(
            posted(&PlayerCommand::SeekTo(12.5)),
            [call("seekTo", json!([12.5, true]))]
        );
        assert_eq!(
            posted(&PlayerCommand::SetRate(1.5)),
            [call("setPlaybackRate", json!([1.5]))]
        );
        assert_eq!(
            posted(&PlayerCommand::SetVolume(40)),
            [call("setVolume", json!([40]))]
        );
        assert_eq!(posted(&PlayerCommand::Mute), [call("mute", json!([]))]);
        assert_eq!(posted(&PlayerCommand::Unmute), [call("unMute", json!([]))]);
        assert_eq!(
            posted(&PlayerCommand::SetQuality("hd720".into())),
            [call("setPlaybackQuality", json!(["hd720"]))]
        );
        let listen = posted(&PlayerCommand::Listen);
        assert_eq!(listen.len(), 4);
        assert_eq!(
            listen[0],
            call("addEventListener", json!(["onStateChange"]))
        );
    }

    #[test]
    fn page_commands_have_the_shape_the_page_reads() {
        let load = PlayerCommand::Load {
            video_id: ID.into(),
            start: 5.0,
        };
        let wire = sent(&load);
        assert_eq!(wire[0]["cmd"], "load");
        let embed = wire[0]["embed_url"].as_str().unwrap();
        assert!(embed.contains("/embed/dQw4w9WgXcQ?"));
        assert!(embed.contains("start=5"));
        assert!(embed.contains("origin=http%3A%2F%2F127.0.0.1%3A1"));
        assert_eq!(
            wire[0]["watch_url"],
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        assert_eq!(sent(&PlayerCommand::Unload), [json!({"cmd":"unload"})]);
        assert_eq!(
            sent(&PlayerCommand::ShowError(100)),
            [json!({"cmd":"error","text":"The video was removed or is private."})]
        );
        assert_eq!(
            sent(&PlayerCommand::Texts),
            [json!({
                "cmd": "texts",
                "lang": "en",
                "title": "Watch together",
                "gate": "Click to start watching together",
                "open": "Open on YouTube",
            })]
        );
        assert_eq!(
            sent(&PlayerCommand::ClearError),
            [json!({"cmd":"clear_error"})]
        );
        let bad = PlayerCommand::Load {
            video_id: "bad".into(),
            start: 0.0,
        };
        assert!(sent(&bad).is_empty());
    }
}
