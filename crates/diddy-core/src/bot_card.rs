//! Bot cards: a bot sends a normal message (`body` stays the plain text for
//! every other client) and structured data in `content["dev.diddy.card"]`,
//! which Diddy draws as a card. The same protocol as the previous client
//! (`cinny/src/app/plugins/botCard.ts`, `docs/bot-cards.md` there).
//!
//! Everything here is untrusted input from the network: only known kinds,
//! strings are cleaned and cut, numbers must be finite, images only as
//! `mxc://` URIs, links only http(s), and buttons only send text that looks
//! like a bot command.

use anyhow::Context as _;
use matrix_sdk::ruma::RoomId;
use reqwest::Url;
use serde_json::{Map, Value};

use crate::service::{Core, CoreFuture};

/// The key of the card in a message's content.
pub const CARD_KEY: &str = "dev.diddy.card";
/// Set on the message a card button sends, so Diddy hides it in the chat.
pub const CARD_ACTION_KEY: &str = "dev.diddy.card_action";
/// Most entries of the player's "⋯" menu.
pub const MORE_MAX: usize = 16;

const WEEK_SECONDS: f64 = 86_400. * 7.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardTone {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackState {
    Searching,
    Downloading,
    Playing,
    Paused,
    Stopped,
    Error,
}

impl TrackState {
    fn parse(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "searching" => Self::Searching,
            "downloading" => Self::Downloading,
            "playing" => Self::Playing,
            "paused" => Self::Paused,
            "stopped" => Self::Stopped,
            "error" => Self::Error,
            _ => return None,
        })
    }

    /// The chip of the classic track card.
    pub fn label(self) -> &'static str {
        match self {
            Self::Searching => "Searching",
            Self::Downloading => "Downloading",
            Self::Playing => "Now playing",
            Self::Paused => "Paused",
            Self::Stopped => "Stopped",
            Self::Error => "Error",
        }
    }

    /// The first line of the player card.
    pub fn player_label(self) -> &'static str {
        match self {
            Self::Searching => "Searching",
            Self::Downloading => "Loading",
            Self::Playing => "Now playing",
            Self::Paused => "Paused",
            Self::Stopped => "Stopped",
            Self::Error => "Error",
        }
    }

    /// Still looking for or loading the track: the chip's dot pulses.
    pub fn busy(self) -> bool {
        matches!(self, Self::Searching | Self::Downloading)
    }
}

/// A button: its label and the command it sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardAction {
    pub label: String,
    pub send: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueueItem {
    pub title: String,
    pub artist: Option<String>,
    /// Seconds.
    pub duration: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpItem {
    pub usage: String,
    pub desc: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpGroup {
    pub title: String,
    pub items: Vec<HelpItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChartItem {
    pub label: String,
    pub value: f64,
    pub sub: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub title: String,
    pub unit: Option<String>,
    pub items: Vec<ChartItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpNextItem {
    pub title: String,
    pub artist: Option<String>,
}

/// The player buttons of a track card. When present the card is drawn as a
/// player and `actions` are left out (older clients still use them).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerControls {
    pub prev: Option<String>,
    /// `!pause` while playing, `!resume` while paused.
    pub toggle: Option<String>,
    pub skip: Option<String>,
    /// Command prefix: the volume slider sends `<volume> N`.
    pub volume: Option<String>,
    /// Opens the bot's web dashboard (the bot answers with a link).
    pub dashboard: Option<String>,
}

impl PlayerControls {
    pub fn is_empty(&self) -> bool {
        self.prev.is_none()
            && self.toggle.is_none()
            && self.skip.is_none()
            && self.volume.is_none()
            && self.dashboard.is_none()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackCard {
    pub state: TrackState,
    pub title: String,
    pub artist: Option<String>,
    /// Length in seconds.
    pub duration: Option<f64>,
    /// Position in seconds at `started_at`.
    pub position: Option<f64>,
    /// The bot's clock (Unix ms) when `position` was measured, so the client
    /// moves the bar on its own.
    pub started_at: Option<f64>,
    /// `mxc://` cover.
    pub thumbnail: Option<String>,
    pub url: Option<String>,
    pub source: Option<String>,
    pub note: Option<String>,
    /// Command for seeking: a click sends `<seek> <m:ss>`.
    pub seek: Option<String>,
    /// The bot's volume.
    pub volume: Option<f64>,
    pub actions: Vec<CardAction>,
    /// Room name for the "Now playing in" line.
    pub room: Option<String>,
    /// Who asked for the track.
    pub requested_by: Option<String>,
    pub up_next: Vec<UpNextItem>,
    pub controls: Option<PlayerControls>,
    /// Upper end of the volume slider (100 if not given).
    pub volume_max: Option<f64>,
    /// Extra commands in the player's "⋯" menu.
    pub more: Vec<CardAction>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueueCard {
    pub now: Option<QueueItem>,
    pub items: Vec<QueueItem>,
    pub total: f64,
    pub actions: Vec<CardAction>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    pub title: String,
    pub subtitle: Option<String>,
    pub duration: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListCard {
    pub title: String,
    pub items: Vec<ListItem>,
    pub total: f64,
    pub empty: Option<String>,
    pub actions: Vec<CardAction>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsCard {
    pub title: String,
    pub charts: Vec<Chart>,
    pub actions: Vec<CardAction>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteCard {
    pub text: String,
    pub tone: CardTone,
    pub icon: Option<String>,
    /// http(s) link shown as a small button in the chip.
    pub url: Option<String>,
    pub link_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BotCard {
    Track(Box<TrackCard>),
    Queue(QueueCard),
    Help {
        groups: Vec<HelpGroup>,
        note: Option<String>,
    },
    List(ListCard),
    Stats(StatsCard),
    Note(NoteCard),
}

/// Printable text in one piece, cut to `max` characters with an ellipsis.
fn text(value: Option<&Value>, max: usize) -> Option<String> {
    let clean: String = value?
        .as_str()?
        .chars()
        .filter(|c| !is_dropped_control(*c))
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return None;
    }
    if clean.chars().count() > max {
        let mut cut: String = clean.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        Some(cut)
    } else {
        Some(clean.to_owned())
    }
}

/// Control characters except tab, line feed and carriage return.
pub(crate) fn is_dropped_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}')
}

/// A finite number from 0 to `max`.
fn num(value: Option<&Value>, max: f64) -> Option<f64> {
    value?
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0. && *n <= max)
}

fn http_url(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?;
    if raw.len() > 2000 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// `mxc://server/id`, the only kind of picture a card may show.
pub(crate) fn is_mxc(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("mxc://") else {
        return false;
    };
    let Some((server, id)) = rest.split_once('/') else {
        return false;
    };
    let part = |s: &str| {
        (1..=255).contains(&s.len()) && !s.contains('/') && !s.chars().any(char::is_whitespace)
    };
    part(server) && part(id)
}

/// A bot command: `!` or `/`, then a word.
fn looks_like_command(send: &str) -> bool {
    let mut chars = send.chars();
    matches!(chars.next(), Some('!' | '/')) && chars.next().is_some_and(|c| !c.is_whitespace())
}

fn actions(value: Option<&Value>, max: usize) -> Vec<CardAction> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .take(max)
        .filter_map(Value::as_object)
        .filter_map(|action| {
            let label = text(action.get("label"), 24)?;
            let send = text(action.get("send"), 120)?;
            // A button only types a bot command for you: it has to look like one.
            looks_like_command(&send).then_some(CardAction { label, send })
        })
        .collect()
}

/// `!word` or `!word arg`: a player button, short enough that the volume
/// still fits behind it.
fn command(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?;
    if raw.chars().count() > 60 {
        return None;
    }
    let mut parts = raw.split(' ');
    let head = parts.next()?;
    let arg = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let word_ok = |word: &str, max: usize| {
        let count = word.chars().count();
        (1..=max).contains(&count) && !word.chars().any(char::is_whitespace)
    };
    let mut head_chars = head.chars();
    let prefix_ok = matches!(head_chars.next(), Some('!' | '/'));
    let ok = prefix_ok && word_ok(head_chars.as_str(), 30) && arg.is_none_or(|a| word_ok(a, 20));
    ok.then(|| raw.to_owned())
}

fn controls(value: Option<&Value>) -> Option<PlayerControls> {
    let raw = value?.as_object()?;
    Some(PlayerControls {
        prev: command(raw.get("prev")),
        toggle: command(raw.get("toggle")),
        skip: command(raw.get("skip")),
        volume: command(raw.get("volume")),
        dashboard: command(raw.get("dashboard")),
    })
}

fn up_next(value: Option<&Value>) -> Vec<UpNextItem> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .take(20)
        .filter_map(Value::as_object)
        .filter_map(|item| {
            Some(UpNextItem {
                title: text(item.get("title"), 160)?,
                artist: text(item.get("artist"), 120),
            })
        })
        .take(3)
        .collect()
}

fn queue_item(value: Option<&Value>) -> Option<QueueItem> {
    let item = value?.as_object()?;
    Some(QueueItem {
        title: text(item.get("title"), 160)?,
        artist: text(item.get("artist"), 120),
        duration: num(item.get("duration"), WEEK_SECONDS),
    })
}

fn array(raw: &Map<String, Value>, key: &str) -> Vec<Value> {
    raw.get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The card of a message content, or `None` when there is none or it is not
/// valid (the message then shows its `body`).
pub fn parse_bot_card(content: &Value) -> Option<BotCard> {
    let raw = content.get(CARD_KEY)?.as_object()?;
    if raw.get("v").and_then(Value::as_f64) != Some(1.) {
        return None;
    }
    match raw.get("kind")?.as_str()? {
        "track" => {
            let title = text(raw.get("title"), 200)?;
            let state = TrackState::parse(raw.get("state")?)?;
            let thumbnail = raw
                .get("thumbnail")
                .and_then(Value::as_str)
                .filter(|t| is_mxc(t))
                .map(ToOwned::to_owned);
            let seek = raw
                .get("seek")
                .and_then(Value::as_str)
                .filter(|s| {
                    let mut chars = s.chars();
                    matches!(chars.next(), Some('!' | '/'))
                        && (1..=30).contains(&chars.as_str().chars().count())
                        && !chars.as_str().chars().any(char::is_whitespace)
                })
                .map(ToOwned::to_owned);
            Some(BotCard::Track(Box::new(TrackCard {
                state,
                title,
                artist: text(raw.get("artist"), 120),
                duration: num(raw.get("duration"), WEEK_SECONDS),
                position: num(raw.get("position"), WEEK_SECONDS),
                started_at: num(raw.get("startedAt"), 4e12),
                thumbnail,
                url: http_url(raw.get("url")),
                source: text(raw.get("source"), 30),
                note: text(raw.get("note"), 200),
                seek,
                volume: num(raw.get("volume"), 1000.),
                actions: actions(raw.get("actions"), 10),
                room: text(raw.get("room"), 80),
                requested_by: text(raw.get("requestedBy"), 80),
                up_next: up_next(raw.get("upNext")),
                controls: controls(raw.get("controls")),
                volume_max: num(raw.get("volumeMax"), 1000.).filter(|max| *max > 0.),
                more: actions(raw.get("more"), MORE_MAX),
            })))
        }
        "queue" => {
            let items: Vec<QueueItem> = array(raw, "items")
                .iter()
                .take(50)
                .filter_map(|item| queue_item(Some(item)))
                .collect();
            let total = num(raw.get("total"), 1e6).unwrap_or(items.len() as f64);
            Some(BotCard::Queue(QueueCard {
                now: queue_item(raw.get("now")),
                items,
                total,
                actions: actions(raw.get("actions"), 10),
            }))
        }
        "help" => {
            let groups: Vec<HelpGroup> = array(raw, "groups")
                .iter()
                .take(12)
                .filter_map(Value::as_object)
                .filter_map(|group| {
                    let title = text(group.get("title"), 60)?;
                    let items: Vec<HelpItem> = array(group, "items")
                        .iter()
                        .take(20)
                        .filter_map(Value::as_object)
                        .filter_map(|item| {
                            Some(HelpItem {
                                usage: text(item.get("usage"), 120)?,
                                desc: text(item.get("desc"), 200)?,
                            })
                        })
                        .collect();
                    (!items.is_empty()).then_some(HelpGroup { title, items })
                })
                .collect();
            if groups.is_empty() {
                return None;
            }
            Some(BotCard::Help {
                groups,
                note: text(raw.get("note"), 400),
            })
        }
        "list" => {
            let title = text(raw.get("title"), 100)?;
            let items: Vec<ListItem> = array(raw, "items")
                .iter()
                .take(50)
                .filter_map(Value::as_object)
                .filter_map(|item| {
                    Some(ListItem {
                        title: text(item.get("title"), 160)?,
                        subtitle: text(item.get("subtitle"), 120),
                        duration: num(item.get("duration"), WEEK_SECONDS),
                    })
                })
                .collect();
            let total = num(raw.get("total"), 1e6).unwrap_or(items.len() as f64);
            Some(BotCard::List(ListCard {
                title,
                items,
                total,
                empty: text(raw.get("empty"), 200),
                actions: actions(raw.get("actions"), 10),
            }))
        }
        "stats" => {
            let title = text(raw.get("title"), 100);
            let charts: Vec<Chart> = array(raw, "charts")
                .iter()
                .take(6)
                .filter_map(Value::as_object)
                .filter_map(|chart| {
                    let title = text(chart.get("title"), 80)?;
                    let items: Vec<ChartItem> = array(chart, "items")
                        .iter()
                        .take(15)
                        .filter_map(Value::as_object)
                        .filter_map(|item| {
                            Some(ChartItem {
                                label: text(item.get("label"), 120)?,
                                value: num(item.get("value"), 1e12)?,
                                sub: text(item.get("sub"), 60),
                            })
                        })
                        .collect();
                    (!items.is_empty()).then(|| Chart {
                        title,
                        unit: text(chart.get("unit"), 12),
                        items,
                    })
                })
                .collect();
            let title = title?;
            if charts.is_empty() {
                return None;
            }
            Some(BotCard::Stats(StatsCard {
                title,
                charts,
                actions: actions(raw.get("actions"), 10),
            }))
        }
        "note" => {
            let body = text(raw.get("text"), 300)?;
            let tone = match raw.get("tone").and_then(Value::as_str) {
                Some("success") => CardTone::Success,
                Some("warning") => CardTone::Warning,
                Some("error") => CardTone::Error,
                _ => CardTone::Info,
            };
            let url = http_url(raw.get("url"));
            let link_label = url.as_ref().and_then(|_| text(raw.get("linkLabel"), 40));
            Some(BotCard::Note(NoteCard {
                text: body,
                tone,
                icon: text(raw.get("icon"), 8),
                url,
                link_label,
            }))
        }
        _ => None,
    }
}

/// `3:17` or `1:02:03`.
pub fn format_card_time(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.).floor() as u64
    } else {
        0
    };
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Where a track is at `now_ms` (Unix ms), in seconds, no further than its
/// length. Only a playing track with a start time moves.
pub fn live_position(card: &TrackCard, now_ms: f64) -> Option<f64> {
    let position = card.position?;
    let elapsed = match (card.state, card.started_at) {
        (TrackState::Playing, Some(started)) => ((now_ms - started) / 1000.).max(0.),
        _ => 0.,
    };
    let position = position + elapsed;
    Some(card.duration.map_or(position, |d| position.min(d)))
}

/// Whether the bar still moves at `now_ms`: a playing track with a known
/// start, position and length that has not reached its end. Old cards in the
/// history stop ticking.
pub fn track_ticks(card: &TrackCard, now_ms: f64) -> bool {
    let (TrackState::Playing, Some(duration), Some(_)) =
        (card.state, card.duration, card.started_at)
    else {
        return false;
    };
    live_position(card, now_ms).is_some_and(|position| position < duration)
}

/// 0..1 of the bar, if position and length are known.
pub fn track_ratio(position: Option<f64>, duration: Option<f64>) -> Option<f64> {
    match (position, duration) {
        (Some(position), Some(duration)) if duration > 0. => Some((position / duration).min(1.)),
        _ => None,
    }
}

/// Whether clicks on the bar seek: the bot gave a seek command, and the
/// track is playing or paused with a known position and length.
pub fn seekable(card: &TrackCard, position: Option<f64>) -> bool {
    card.seek.is_some()
        && card.duration.is_some()
        && position.is_some()
        && matches!(card.state, TrackState::Playing | TrackState::Paused)
}

/// The command a click on `fraction` of the bar sends: `!seek 1:23`.
pub fn seek_command(seek: &str, fraction: f64, duration: f64) -> String {
    format!(
        "{seek} {}",
        format_card_time(fraction.clamp(0., 1.) * duration)
    )
}

/// The command the volume slider sends: `!volume 40`.
pub fn volume_command(prefix: &str, value: f64, max: f64) -> String {
    format!("{prefix} {}", value.clamp(0., max).round() as u64)
}

/// The first line of a player card: "Now playing in Lounge".
pub fn player_header(card: &TrackCard) -> String {
    let label = card.state.player_label();
    match &card.room {
        Some(room) if matches!(card.state, TrackState::Playing | TrackState::Paused) => {
            format!("{label} in {room}")
        }
        _ => label.to_owned(),
    }
}

/// The line under a player card's title: "Artist · requested by Bob".
pub fn player_subtitle(card: &TrackCard) -> String {
    let requested = card
        .requested_by
        .as_ref()
        .map(|by| format!("requested by {by}"));
    [card.artist.clone(), requested]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// "… and 3 more" under a queue or list that was cut.
pub fn more_line(total: f64, shown: usize) -> Option<String> {
    let more = total - shown as f64;
    (more >= 1.).then(|| format!("… and {} more", more.floor() as u64))
}

/// A chart value without needless decimals: `12` or `3.5`.
pub fn trim_number(value: f64) -> String {
    if value.fract() == 0. {
        format!("{value}")
    } else {
        format!("{value:.1}")
    }
}

/// Bar width of a chart value, as a fraction of the largest (at least 2 %).
pub fn chart_fraction(value: f64, max: f64) -> f64 {
    (value / max.max(1.)).clamp(0.02, 1.)
}

/// A command that a card button sent for you (`!pause`, `!seek 1:23`): Diddy
/// hides it in the timeline, since the card itself changes. The flag alone is
/// not enough, anyone could set it on any message, so only short texts that
/// look like bot commands count: a real message is never hidden.
pub fn is_card_action_message(content: &Value) -> bool {
    if content.get(CARD_ACTION_KEY) != Some(&Value::Bool(true))
        || content.get("msgtype").and_then(Value::as_str) != Some("m.text")
    {
        return false;
    }
    let Some(body) = content.get("body").and_then(Value::as_str) else {
        return false;
    };
    if body.chars().count() > 60 {
        return false;
    }
    let mut parts = body.split(' ');
    let Some(head) = parts.next() else {
        return false;
    };
    let mut head_chars = head.chars();
    if !matches!(head_chars.next(), Some('!' | '/')) {
        return false;
    }
    let word = |w: &str, max: usize| {
        let count = w.chars().count();
        (1..=max).contains(&count) && !w.chars().any(char::is_whitespace)
    };
    if !word(head_chars.as_str(), 30) {
        return false;
    }
    let args: Vec<&str> = parts.collect();
    args.len() <= 2 && args.iter().all(|a| word(a, 20))
}

/// The content a card button sends: a plain text message with the flag that
/// hides it in Diddy.
pub fn card_action_content(command: &str) -> Value {
    serde_json::json!({
        "msgtype": "m.text",
        "body": command,
        CARD_ACTION_KEY: true,
    })
}

impl Core {
    /// Sends the command of a card button as you. It goes out directly, not
    /// through the send queue, so no local echo shows up: the message is
    /// hidden in the timeline anyway and the card changes instead.
    pub fn send_card_action(&self, room_id: String, command: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            room.send_raw("m.room.message", card_action_content(&command))
                .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The previous client's shared fixtures: every case parses (or not) as
    /// they say.
    #[test]
    fn the_previous_clients_fixtures_parse() {
        let fixtures: Value =
            serde_json::from_str(include_str!("fixtures/bot-cards.json")).expect("fixtures");
        for case in fixtures["cases"].as_array().expect("cases") {
            let name = case["name"].as_str().unwrap_or_default();
            let card = parse_bot_card(&case["content"]);
            let expect = &case["expect"];
            if expect.is_null() {
                assert_eq!(card, None, "{name}");
                continue;
            }
            let card = card.unwrap_or_else(|| panic!("{name}: no card"));
            let (kind, fields): (&str, Vec<(&str, Value)>) = match &card {
                BotCard::Track(t) => (
                    "track",
                    vec![
                        ("state", json!(format!("{:?}", t.state).to_lowercase())),
                        ("title", json!(t.title)),
                        ("actions", json!(t.actions.len())),
                    ],
                ),
                BotCard::Queue(q) => (
                    "queue",
                    vec![("items", json!(q.items.len())), ("total", json!(q.total))],
                ),
                BotCard::Help { groups, .. } => ("help", vec![("groups", json!(groups.len()))]),
                BotCard::List(l) => (
                    "list",
                    vec![("title", json!(l.title)), ("items", json!(l.items.len()))],
                ),
                BotCard::Stats(s) => (
                    "stats",
                    vec![("title", json!(s.title)), ("charts", json!(s.charts.len()))],
                ),
                BotCard::Note(n) => (
                    "note",
                    vec![
                        ("text", json!(n.text)),
                        ("tone", json!(format!("{:?}", n.tone).to_lowercase())),
                    ],
                ),
            };
            assert_eq!(expect["kind"], json!(kind), "{name}");
            for (key, value) in fields {
                if let Some(expected) = expect.get(key) {
                    let matches = match (expected.as_f64(), value.as_f64()) {
                        (Some(a), Some(b)) => (a - b).abs() < f64::EPSILON,
                        _ => *expected == value,
                    };
                    assert!(matches, "{name}: {key} is {value}, expected {expected}");
                }
            }
        }
    }

    fn track(extra: Value) -> Value {
        let mut card = json!({"v": 1, "kind": "track", "state": "playing", "title": "T"});
        if let (Some(card), Some(extra)) = (card.as_object_mut(), extra.as_object()) {
            card.extend(extra.clone());
        }
        json!({"msgtype": "m.notice", "body": "x", CARD_KEY: card})
    }

    fn parse_track(extra: Value) -> TrackCard {
        match parse_bot_card(&track(extra)) {
            Some(BotCard::Track(card)) => *card,
            other => panic!("not a track card: {other:?}"),
        }
    }

    #[test]
    fn untrusted_fields_are_cleaned() {
        let card = parse_track(json!({
            "title": "  a\u{0}b\n  ",
            "thumbnail": "https://evil.example/x.png",
            "url": "javascript:alert(1)",
            "duration": f64::MAX,
            "position": -3,
            "volume": 50,
        }));
        assert_eq!(card.title, "ab");
        assert_eq!(card.thumbnail, None);
        assert_eq!(card.url, None);
        assert_eq!(card.duration, None);
        assert_eq!(card.position, None);
        assert_eq!(card.volume, Some(50.));
        let long = "x".repeat(300);
        let card = parse_track(json!({"title": long, "thumbnail": "mxc://a.b/c"}));
        assert_eq!(card.title.chars().count(), 200);
        assert!(card.title.ends_with('…'));
        assert_eq!(card.thumbnail.as_deref(), Some("mxc://a.b/c"));
    }

    #[test]
    fn player_controls_must_look_like_commands() {
        let card = parse_track(json!({"controls": {
            "prev": "!prev",
            "toggle": "pause",
            "skip": "!skip now please",
            "volume": "!volume",
            "dashboard": "/dash board",
        }}));
        let controls = card.controls.expect("controls");
        assert_eq!(controls.prev.as_deref(), Some("!prev"));
        assert_eq!(controls.toggle, None);
        assert_eq!(controls.skip, None);
        assert_eq!(controls.volume.as_deref(), Some("!volume"));
        assert_eq!(controls.dashboard.as_deref(), Some("/dash board"));
    }

    #[test]
    fn the_player_menu_takes_sixteen_and_up_next_three() {
        let more: Vec<Value> = (0..20)
            .map(|i| json!({"label": format!("L{i}"), "send": format!("!c{i}")}))
            .collect();
        let up: Vec<Value> = (0..5).map(|i| json!({"title": format!("S{i}")})).collect();
        let card = parse_track(json!({"more": more, "upNext": up}));
        assert_eq!(card.more.len(), MORE_MAX);
        assert_eq!(card.up_next.len(), 3);
    }

    #[test]
    fn the_bar_moves_while_playing_and_stops_at_the_end() {
        let mut card = parse_track(json!({"duration": 100, "position": 10, "startedAt": 1000}));
        assert_eq!(live_position(&card, 6000.), Some(15.));
        assert!(track_ticks(&card, 6000.));
        assert_eq!(live_position(&card, 1_000_000.), Some(100.));
        assert!(!track_ticks(&card, 1_000_000.));
        card.state = TrackState::Paused;
        assert_eq!(live_position(&card, 6000.), Some(10.));
        assert!(!track_ticks(&card, 6000.));
        assert_eq!(track_ratio(Some(25.), Some(100.)), Some(0.25));
        assert_eq!(track_ratio(Some(25.), Some(0.)), None);
    }

    #[test]
    fn seeking_and_volume_commands() {
        let card = parse_track(json!({"duration": 200, "position": 0, "seek": "!seek"}));
        assert!(seekable(&card, Some(0.)));
        assert!(!seekable(&card, None));
        assert_eq!(seek_command("!seek", 0.5, 200.), "!seek 1:40");
        assert_eq!(seek_command("!seek", 2., 200.), "!seek 3:20");
        assert_eq!(volume_command("!volume", 40.4, 100.), "!volume 40");
        assert_eq!(volume_command("!volume", 400., 150.), "!volume 150");
        let stopped =
            parse_track(json!({"state": "stopped", "duration": 1, "position": 0, "seek": "!seek"}));
        assert!(!seekable(&stopped, Some(0.)));
    }

    #[test]
    fn texts_of_the_cards() {
        assert_eq!(format_card_time(197.9), "3:17");
        assert_eq!(format_card_time(3723.), "1:02:03");
        assert_eq!(format_card_time(-4.), "0:00");
        let card = parse_track(json!({"room": "Lounge", "artist": "A", "requestedBy": "Bob"}));
        assert_eq!(player_header(&card), "Now playing in Lounge");
        assert_eq!(player_subtitle(&card), "A · requested by Bob");
        let card = parse_track(json!({"state": "downloading", "room": "Lounge"}));
        assert_eq!(player_header(&card), "Loading");
        assert_eq!(player_subtitle(&card), "");
        assert_eq!(more_line(5., 2).as_deref(), Some("… and 3 more"));
        assert_eq!(more_line(2., 2), None);
        assert_eq!(trim_number(12.), "12");
        assert_eq!(trim_number(3.46), "3.5");
        assert!((chart_fraction(0., 10.) - 0.02).abs() < 1e-9);
        assert!((chart_fraction(5., 10.) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn only_command_shaped_card_actions_are_hidden() {
        let action = |body: &str| card_action_content(body);
        assert!(is_card_action_message(&action("!pause")));
        assert!(is_card_action_message(&action("!seek 1:23")));
        assert!(is_card_action_message(&action("!volume -10 x")));
        assert!(!is_card_action_message(&action("!a b c d")));
        assert!(!is_card_action_message(&action("hello there")));
        assert!(!is_card_action_message(
            &json!({"msgtype": "m.text", "body": "!pause"})
        ));
        assert!(!is_card_action_message(
            &json!({"msgtype": "m.notice", "body": "!pause", CARD_ACTION_KEY: true})
        ));
    }
}
