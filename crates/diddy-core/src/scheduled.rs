use diddy_i18n::{t, t_mark, tn};
use matrix_sdk::ruma::events::Mentions;
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk::ruma::{EventId, OwnedUserId, UserId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::outgoing::{Mention, Outgoing, text_content};
use crate::reply_relation::reply_relation;

/// The feature flag of MSC4140 in `/versions`.
pub const DELAYED_EVENTS_FEATURE: &str = "org.matrix.msc4140";

const MINUTE: u64 = 60 * 1000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// A scheduled message must be at least this far ahead, otherwise it can as
/// well be sent now.
pub const MIN_LEAD_MS: u64 = MINUTE;
/// And at most this far: a year.
pub const MAX_AHEAD_MS: u64 = 365 * DAY;
/// A local message that goes out this much after its time counts as sent late.
pub const LATE_AFTER_MS: u64 = 2 * MINUTE;

/// Where a scheduled message waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Server,
    Local,
}

impl Route {
    /// "Sent by the server" / "Only while Diddy runs", in the list of
    /// scheduled messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::Server => t!("Sent by the server"),
            Self::Local => t!("Only while Diddy runs"),
        }
    }
}

/// Why a message takes the route it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouteReason {
    Server,
    /// The user picked "Send from this device instead".
    ChosenLocal,
    NoServerSupport,
    TooFarForServer,
    /// The server refused or could not be reached while scheduling.
    ServerFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteInput {
    /// The homeserver lists `org.matrix.msc4140` in `/versions`.
    pub server_support: bool,
    pub delay_ms: u64,
    /// The longest delay the server accepts, when known (from `/capabilities`
    /// or learned from a refusal).
    pub max_delay_ms: Option<u64>,
    /// The user picked "only from this device".
    pub prefer_local: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteChoice {
    pub route: Route,
    pub reason: RouteReason,
    /// Server route in an encrypted room: the event is encrypted now.
    pub encrypted_ahead: bool,
}

/// The server when it can, otherwise this device; the reason is shown in the
/// dialog. `encrypted`: the room is end-to-end encrypted.
pub fn choose_route(input: RouteInput, encrypted: bool) -> RouteChoice {
    let local = |reason| RouteChoice {
        route: Route::Local,
        reason,
        encrypted_ahead: false,
    };
    if input.prefer_local {
        return local(RouteReason::ChosenLocal);
    }
    if !input.server_support {
        return local(RouteReason::NoServerSupport);
    }
    if input.max_delay_ms.is_some_and(|max| input.delay_ms > max) {
        return local(RouteReason::TooFarForServer);
    }
    RouteChoice {
        route: Route::Server,
        reason: RouteReason::Server,
        encrypted_ahead: encrypted,
    }
}

/// Whether the server route could be used at all, which decides if "Send from
/// this device instead" is offered.
pub fn server_route_possible(input: RouteInput, encrypted: bool) -> bool {
    choose_route(
        RouteInput {
            prefer_local: false,
            ..input
        },
        encrypted,
    )
    .route
        == Route::Server
}

/// What the route means, in one or two sentences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteExplanation {
    pub title: &'static str,
    pub text: String,
}

pub fn route_explanation(choice: RouteChoice, max_delay_ms: Option<u64>) -> RouteExplanation {
    if choice.route == Route::Server {
        return RouteExplanation {
            title: Route::Server.label(),
            text: if choice.encrypted_ahead {
                t!("Your homeserver sends it at that time, even if Diddy is closed. It is encrypted now: people or devices that join this chat before then may not be able to read it.").to_owned()
            } else {
                t!("Your homeserver sends it at that time, even if Diddy is closed.").to_owned()
            },
        };
    }
    let local = t!(
        "Sent by this device at that time if Diddy is running; otherwise as soon as you open Diddy again (marked as sent late)."
    );
    let why = match choice.reason {
        RouteReason::NoServerSupport => {
            Some(t!("Your homeserver does not support scheduled messages.").to_owned())
        }
        RouteReason::TooFarForServer => Some(match max_delay_ms {
            Some(max) => t!(
                "Your homeserver schedules at most {{duration}} ahead.",
                duration = format_duration(max)
            ),
            None => t!("Your homeserver does not accept such a long delay.").to_owned(),
        }),
        RouteReason::ServerFailed => Some(t!("Your homeserver could not schedule it.").to_owned()),
        RouteReason::Server | RouteReason::ChosenLocal => None,
    };
    RouteExplanation {
        title: Route::Local.label(),
        text: match why {
            Some(why) => format!("{why} {local}"),
            None => local.to_owned(),
        },
    }
}

/// "1 hour", "2 days", "30 minutes": the server's limit in the dialog.
pub fn format_duration(ms: u64) -> String {
    if ms >= DAY && ms.is_multiple_of(DAY) {
        tn!("{{count}} day", "{{count}} days", ms / DAY)
    } else if ms >= HOUR {
        tn!("{{count}} hour", "{{count}} hours", ms / HOUR)
    } else {
        tn!(
            "{{count}} minute",
            "{{count}} minutes",
            (ms / MINUTE).max(1)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendAtCheck {
    Ok,
    Past,
    TooSoon,
    TooFar,
}

impl SendAtCheck {
    /// Shown in red under the date and time choice; `None` when it is fine.
    pub fn message(self) -> Option<&'static str> {
        match self {
            Self::Ok => None,
            Self::TooFar => Some(t!("At most one year ahead.")),
            Self::Past | Self::TooSoon => Some(t!("Pick a time at least a minute from now.")),
        }
    }
}

/// Whether a picked time can be scheduled.
pub fn check_send_at(at_ms: u64, now_ms: u64) -> SendAtCheck {
    if at_ms <= now_ms {
        SendAtCheck::Past
    } else if at_ms - now_ms < MIN_LEAD_MS {
        SendAtCheck::TooSoon
    } else if at_ms - now_ms > MAX_AHEAD_MS {
        SendAtCheck::TooFar
    } else {
        SendAtCheck::Ok
    }
}

/// Whether a refusal says the delay was too long. The outer `Option` is the
/// answer, the inner one the server's limit if it named one. Synapse answers
/// `M_UNKNOWN` with `org.matrix.msc4140.errcode: M_MAX_DELAY_EXCEEDED` and
/// `org.matrix.msc4140.max_delay`, the MSC names `M_MAX_DELAY_EXCEEDED` and
/// `max_delay`, and tuwunel answers `ORG.MATRIX.MSC4140_DELAY_TOO_LARGE`
/// without a limit (it lists it in `/capabilities`).
pub fn max_delay_exceeded(body: &Value) -> Option<Option<u64>> {
    let errcode = body.get("errcode").and_then(Value::as_str).unwrap_or("");
    let unstable = body
        .get("org.matrix.msc4140.errcode")
        .and_then(Value::as_str)
        .unwrap_or("");
    let exceeded = |code: &str| {
        let code = code.to_ascii_uppercase();
        code == "M_MAX_DELAY_EXCEEDED" || code == "ORG.MATRIX.MSC4140_DELAY_TOO_LARGE"
    };
    if !exceeded(errcode) && !exceeded(unstable) {
        return None;
    }
    let limit = body
        .get("org.matrix.msc4140.max_delay")
        .or_else(|| body.get("max_delay"))
        .and_then(Value::as_u64)
        .filter(|limit| *limit > 0);
    Some(limit)
}

/// The longest delay `/capabilities` names: `m.delayed_events` or the
/// unstable `org.matrix.msc4140.delayed_events`, each with `max_delay_ms`.
pub fn max_delay_from_capabilities(capabilities: &Value) -> Option<u64> {
    ["m.delayed_events", "org.matrix.msc4140.delayed_events"]
        .iter()
        .filter_map(|name| capabilities.get(*name))
        .filter_map(|entry| entry.get("max_delay_ms").and_then(Value::as_u64))
        .find(|max| *max > 0)
}

/// One delayed event of the user as `GET /delayed_events` lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerDelayed {
    pub delay_id: String,
    pub room_id: String,
    /// `m.room.message`, or `m.room.encrypted` for an encrypted room.
    pub event_type: String,
    pub content: Value,
    /// When the server will send it, milliseconds since the epoch.
    pub send_at_ms: u64,
}

impl ServerDelayed {
    /// Only plain messages can be shown: an encrypted one scheduled on another
    /// device cannot be read here.
    pub fn is_readable_message(&self) -> bool {
        self.event_type == "m.room.message"
    }
}

const MESSAGE_TYPES: [&str; 2] = ["m.room.message", "m.room.encrypted"];

/// The scheduled timeline messages from a `GET /delayed_events` answer, the
/// soonest first. Synapse answers with `delayed_events`, the current MSC with
/// `scheduled`; both are read. State events (Element Call keeps its "leave the
/// call" event there), finished ones and other types are left out.
pub fn parse_delayed_events(response: &Value) -> Vec<ServerDelayed> {
    let list = response
        .get("scheduled")
        .or_else(|| response.get("delayed_events"))
        .and_then(Value::as_array);
    let mut out: Vec<ServerDelayed> = list
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let text = |key: &str| item.get(key).and_then(Value::as_str);
            let event_type = text("type").filter(|ty| MESSAGE_TYPES.contains(ty))?;
            if item.get("state_key").is_some()
                || item.get("finalised_ts").is_some()
                || item.get("finalized_ts").is_some()
            {
                return None;
            }
            let delay = item.get("delay").and_then(Value::as_u64)?;
            let content = item.get("content").filter(|content| content.is_object())?;
            let since = item
                .get("running_since")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            Some(ServerDelayed {
                delay_id: text("delay_id")?.to_owned(),
                room_id: text("room_id")?.to_owned(),
                event_type: event_type.to_owned(),
                content: content.clone(),
                send_at_ms: since.saturating_add(delay),
            })
        })
        .collect();
    out.sort_by_key(|event| event.send_at_ms);
    out
}

/// A message answered by a scheduled one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledReply {
    pub event_id: String,
    /// Who wrote it, to notify them.
    pub sender_id: String,
    /// For the reply bar when the message is edited.
    pub sender: String,
    pub snippet: String,
    /// The thread it is in, looked up when the answer is scheduled.
    #[serde(default)]
    pub thread_root: Option<String>,
}

/// A person or room named in the text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledMention {
    pub label: String,
    pub target: String,
}

impl From<&Mention> for ScheduledMention {
    fn from(mention: &Mention) -> Self {
        Self {
            label: mention.label.clone(),
            target: mention.target.clone(),
        }
    }
}

impl From<ScheduledMention> for Mention {
    fn from(mention: ScheduledMention) -> Self {
        Self {
            label: mention.label,
            target: mention.target,
        }
    }
}

/// What the composer held, to put it back when the scheduled message is edited.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledDraft {
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<ScheduledMention>,
    #[serde(default)]
    pub reply: Option<ScheduledReply>,
}

/// How far a message of this device is on its way out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Delivery {
    #[default]
    Waiting,
    /// Being handed to the send queue. Found in the file at start, Diddy
    /// stopped in between.
    Sending,
    /// The send queue did not take it. It stays until the user decides.
    Failed { reason: String },
}

/// Why a message found half sent counts as failed: it is not sent again on
/// its own, as the send queue may already have it. Stored in this English
/// form; [`failure_reason`] words it.
pub const INTERRUPTED: &str =
    t_mark!("Diddy stopped while sending it. Check the room before you send it again.");

/// A stored failure reason as it is shown. [`INTERRUPTED`] is worded in the
/// language on screen; anything else is what the error said when it happened.
pub fn failure_reason(reason: &str) -> &str {
    if reason == INTERRUPTED {
        diddy_i18n::text(INTERRUPTED)
    } else {
        reason
    }
}

/// What the records of a file that was just read mean: none is being sent.
pub fn settle_interrupted(records: &mut [ScheduledMessage]) {
    for record in records {
        if record.delivery == Delivery::Sending {
            record.delivery = Delivery::Failed {
                reason: INTERRUPTED.to_owned(),
            };
        }
    }
}

/// What this device keeps for every message it scheduled, on either route.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScheduledMessage {
    pub id: String,
    pub room_id: String,
    pub send_at_ms: u64,
    pub created_at_ms: u64,
    pub route: Route,
    /// Server route: the delay id, to cancel the message or send it now.
    #[serde(default)]
    pub delay_id: Option<String>,
    /// Server route in an encrypted room: encrypted when scheduled.
    #[serde(default)]
    pub encrypted_ahead: bool,
    /// The plain event content (also on the server route, for the list).
    pub content: Value,
    pub draft: ScheduledDraft,
    /// Why the server route was not used.
    #[serde(default)]
    pub reason: Option<RouteReason>,
    /// Only the local route: the server sends the others.
    #[serde(default)]
    pub delivery: Delivery,
}

/// The records this device still has to send on its own.
fn waiting(items: &[ScheduledMessage]) -> impl Iterator<Item = &ScheduledMessage> {
    items
        .iter()
        .filter(|item| item.route == Route::Local && item.delivery == Delivery::Waiting)
}

/// Local messages whose time has come, the oldest first.
pub fn due_messages(items: &[ScheduledMessage], now_ms: u64) -> Vec<&ScheduledMessage> {
    let mut due: Vec<_> = waiting(items)
        .filter(|item| item.send_at_ms <= now_ms)
        .collect();
    due.sort_by_key(|item| item.send_at_ms);
    due
}

/// Milliseconds until the next local message is due; `None` without one.
pub fn next_due_in(items: &[ScheduledMessage], now_ms: u64) -> Option<u64> {
    waiting(items)
        .map(|item| item.send_at_ms.saturating_sub(now_ms))
        .min()
}

/// A local message that went out well after its time.
pub fn was_sent_late(send_at_ms: u64, sent_at_ms: u64) -> bool {
    sent_at_ms.saturating_sub(send_at_ms) > LATE_AFTER_MS
}

/// This device's records compared with the server's list.
#[derive(Clone, Debug, PartialEq)]
pub struct Reconciled {
    /// Records that are still waiting.
    pub keep: Vec<ScheduledMessage>,
    /// Server records the server no longer has: sent or cancelled elsewhere.
    pub gone: Vec<ScheduledMessage>,
    /// Scheduled on the server by another device (or before this device kept
    /// records), as far as they can be read.
    pub others: Vec<ServerDelayed>,
}

/// Only call this with a list the server really returned: on an error nothing
/// may be dropped. Records created at or after `list_requested_at_ms` may be
/// missing from a list that was asked for before they existed.
pub fn reconcile_with_server(
    items: Vec<ScheduledMessage>,
    server: &[ServerDelayed],
    list_requested_at_ms: u64,
) -> Reconciled {
    let mut keep = Vec::new();
    let mut gone = Vec::new();
    for item in items {
        let Some(delay_id) = item
            .delay_id
            .clone()
            .filter(|_| item.route == Route::Server)
        else {
            keep.push(item);
            continue;
        };
        let on_server = server.iter().any(|event| event.delay_id == delay_id);
        let is_new = item.created_at_ms >= list_requested_at_ms;
        if on_server || is_new {
            keep.push(item);
        } else {
            gone.push(item);
        }
    }
    let others = server
        .iter()
        .filter(|event| event.is_readable_message())
        .filter(|event| {
            !keep
                .iter()
                .chain(&gone)
                .any(|item| item.delay_id.as_deref() == Some(event.delay_id.as_str()))
        })
        .cloned()
        .collect();
    Reconciled { keep, gone, others }
}

/// One line of the list of scheduled messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledRow {
    /// The record's id, or the delay id of a message from another device.
    pub key: String,
    pub room_id: String,
    pub send_at_ms: u64,
    pub route: Route,
    /// First line of the text, shortened.
    pub preview: String,
    pub encrypted_ahead: bool,
    /// Scheduled on this device; otherwise on another one.
    pub own: bool,
    pub delivery: Delivery,
    /// The whole text as it was typed, to copy it. Empty for a message of
    /// another device.
    pub text: String,
    /// The name of the room, for a failed message of a room other than the
    /// one the list is for. Filled in by the service.
    pub room_name: Option<String>,
}

/// The rows of one room, the earliest first. A message that was not sent is
/// listed in every room, before the others: its own room may be gone.
pub fn rows_in_room(
    items: &[ScheduledMessage],
    others: &[ServerDelayed],
    room_id: &str,
) -> Vec<ScheduledRow> {
    let own = items
        .iter()
        .filter(|item| item.room_id == room_id || matches!(item.delivery, Delivery::Failed { .. }))
        .map(|item| ScheduledRow {
            key: item.id.clone(),
            room_id: item.room_id.clone(),
            send_at_ms: item.send_at_ms,
            route: item.route,
            preview: message_preview(&item.content, PREVIEW_CHARS),
            encrypted_ahead: item.encrypted_ahead,
            own: true,
            delivery: item.delivery.clone(),
            text: item.draft.text.clone(),
            room_name: None,
        });
    let elsewhere = others
        .iter()
        .filter(|event| event.room_id == room_id)
        .map(|event| ScheduledRow {
            key: event.delay_id.clone(),
            room_id: event.room_id.clone(),
            send_at_ms: event.send_at_ms,
            route: Route::Server,
            preview: message_preview(&event.content, PREVIEW_CHARS),
            encrypted_ahead: false,
            own: false,
            delivery: Delivery::Waiting,
            text: String::new(),
            room_name: None,
        });
    let mut rows: Vec<_> = own.chain(elsewhere).collect();
    rows.sort_by_key(|row| {
        (
            !matches!(row.delivery, Delivery::Failed { .. }),
            row.send_at_ms,
        )
    });
    rows
}

const PREVIEW_CHARS: usize = 80;

/// "1 scheduled message", "3 scheduled messages".
pub fn count_label(count: usize) -> String {
    tn!(
        "{{count}} scheduled message",
        "{{count}} scheduled messages",
        count
    )
}

/// First non-blank line of the body, shortened, for the list.
pub fn message_preview(content: &Value, max: usize) -> String {
    let body = content.get("body").and_then(Value::as_str).unwrap_or("");
    let line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.chars().count() <= max {
        return line.to_owned();
    }
    let cut: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// The event content of a scheduled message: the text as it would be sent now,
/// as an answer to `reply` if there is one.
pub fn message_content(
    message: Outgoing,
    reply: Option<&ScheduledReply>,
) -> serde_json::Result<Value> {
    let mut content: RoomMessageEventContent = text_content(message);
    if let Some(reply) = reply
        && let Ok(event_id) = EventId::parse(&reply.event_id)
    {
        let thread_root = reply.thread_root.as_deref();
        let thread_root = thread_root.and_then(|root| EventId::parse(root).ok());
        content.relates_to = Some(reply_relation(event_id, thread_root));
        // The author of the message answered is told, as with a normal reply.
        if let Ok(user) = UserId::parse(reply.sender_id.as_str()) {
            let user: OwnedUserId = user;
            content = content.add_mentions(Mentions::with_user_ids([user]));
        }
    }
    serde_json::to_value(&content)
}

/// The file `scheduled.json`: records of one account.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct StoredSchedule {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub messages: Vec<ScheduledMessage>,
}

impl StoredSchedule {
    /// The records of `user_id`; those of another account that signed in with
    /// the same data directory before are dropped. An error means the file is
    /// damaged, which is not the same as an empty schedule.
    pub fn decode(bytes: &[u8], user_id: &str) -> serde_json::Result<Vec<ScheduledMessage>> {
        let stored = serde_json::from_slice::<Self>(bytes)?;
        Ok(if stored.user_id == user_id {
            stored.messages
        } else {
            Vec::new()
        })
    }

    pub fn encode(user_id: &str, messages: &[ScheduledMessage]) -> serde_json::Result<String> {
        serde_json::to_string(&serde_json::json!({
            "version": 1,
            "user_id": user_id,
            "messages": messages,
        }))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn input() -> RouteInput {
        RouteInput {
            server_support: true,
            delay_ms: HOUR,
            max_delay_ms: None,
            prefer_local: false,
        }
    }

    fn record(id: &str, route: Route, send_at_ms: u64) -> ScheduledMessage {
        ScheduledMessage {
            id: id.into(),
            room_id: "!r:x".into(),
            send_at_ms,
            created_at_ms: 1000,
            route,
            delay_id: (route == Route::Server).then(|| format!("delay-{id}")),
            encrypted_ahead: false,
            content: json!({"msgtype": "m.text", "body": id}),
            draft: ScheduledDraft::default(),
            reason: None,
            delivery: Delivery::Waiting,
        }
    }

    fn failed(mut item: ScheduledMessage) -> ScheduledMessage {
        item.delivery = Delivery::Failed {
            reason: "no".into(),
        };
        item
    }

    #[test]
    fn only_waiting_messages_are_sent_on_their_own() {
        let mut sending = record("a", Route::Local, 10);
        sending.delivery = Delivery::Sending;
        let items = [
            sending,
            failed(record("b", Route::Local, 20)),
            record("c", Route::Local, 3000),
        ];
        assert!(due_messages(&items, 100).is_empty());
        assert_eq!(next_due_in(&items, 1000), Some(2000));
    }

    #[test]
    fn a_message_found_half_sent_waits_for_the_user() {
        let mut sending = record("a", Route::Local, 10);
        sending.delivery = Delivery::Sending;
        let mut items = [sending, record("b", Route::Local, 20)];
        settle_interrupted(&mut items);
        assert_eq!(
            items[0].delivery,
            Delivery::Failed {
                reason: INTERRUPTED.into()
            }
        );
        assert_eq!(items[1].delivery, Delivery::Waiting);
    }

    #[test]
    fn failed_messages_are_listed_in_every_room_first() {
        let mut gone = failed(record("gone", Route::Local, 90));
        gone.room_id = "!gone:x".into();
        let mut other = record("other", Route::Local, 1);
        other.room_id = "!gone:x".into();
        let items = [record("here", Route::Local, 10), gone, other];
        let rows = rows_in_room(&items, &[], "!r:x");
        let keys: Vec<_> = rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys, ["gone", "here"]);
    }

    #[test]
    fn a_file_from_before_the_delivery_state_still_loads() {
        let text = r#"{"version":1,"user_id":"@me:x","messages":[{"id":"a","room_id":"!r:x",
            "send_at_ms":1,"created_at_ms":1,"route":"local","content":{},
            "draft":{"text":"hi"}}]}"#;
        let records = StoredSchedule::decode(text.as_bytes(), "@me:x").unwrap();
        assert_eq!(records[0].delivery, Delivery::Waiting);
    }

    fn server(delay_id: &str, room: &str, send_at_ms: u64) -> ServerDelayed {
        ServerDelayed {
            delay_id: delay_id.into(),
            room_id: room.into(),
            event_type: "m.room.message".into(),
            content: json!({"body": "hi"}),
            send_at_ms,
        }
    }

    #[test]
    fn the_server_is_preferred_when_it_can() {
        let choice = choose_route(input(), false);
        assert_eq!(choice.route, Route::Server);
        assert!(!choice.encrypted_ahead);
        assert!(choose_route(input(), true).encrypted_ahead);
    }

    #[test]
    fn the_device_is_the_fallback_and_says_why() {
        let reason = |input| choose_route(input, true).reason;
        assert_eq!(
            reason(RouteInput {
                server_support: false,
                ..input()
            }),
            RouteReason::NoServerSupport
        );
        assert_eq!(
            reason(RouteInput {
                max_delay_ms: Some(HOUR - 1),
                ..input()
            }),
            RouteReason::TooFarForServer
        );
        // Exactly the limit is still fine.
        assert_eq!(
            reason(RouteInput {
                max_delay_ms: Some(HOUR),
                ..input()
            }),
            RouteReason::Server
        );
        let chosen = choose_route(
            RouteInput {
                prefer_local: true,
                ..input()
            },
            true,
        );
        assert_eq!(chosen.route, Route::Local);
        assert_eq!(chosen.reason, RouteReason::ChosenLocal);
        assert!(!chosen.encrypted_ahead);
    }

    #[test]
    fn the_switch_is_offered_only_where_the_server_could_send() {
        let possible = |input| {
            server_route_possible(
                RouteInput {
                    prefer_local: true,
                    ..input
                },
                false,
            )
        };
        assert!(possible(input()));
        assert!(!possible(RouteInput {
            server_support: false,
            ..input()
        }));
    }

    #[test]
    fn explanations_say_what_happens() {
        let server = choose_route(input(), true);
        let text = route_explanation(server, None);
        assert_eq!(text.title, "Sent by the server");
        assert!(text.text.contains("may not be able to read it"));
        let plain = route_explanation(choose_route(input(), false), None);
        assert!(!plain.text.contains("encrypted"));

        let local = choose_route(
            RouteInput {
                max_delay_ms: Some(DAY),
                delay_ms: 2 * DAY,
                ..input()
            },
            false,
        );
        let text = route_explanation(local, Some(DAY));
        assert_eq!(text.title, "Only while Diddy runs");
        assert!(
            text.text
                .starts_with("Your homeserver schedules at most 1 day ahead. Sent by this device")
        );
        let chosen = route_explanation(
            choose_route(
                RouteInput {
                    prefer_local: true,
                    ..input()
                },
                false,
            ),
            None,
        );
        assert!(chosen.text.starts_with("Sent by this device"));
    }

    #[test]
    fn durations_read_like_the_previous_client() {
        assert_eq!(format_duration(DAY), "1 day");
        assert_eq!(format_duration(2 * DAY), "2 days");
        assert_eq!(format_duration(36 * HOUR), "36 hours");
        assert_eq!(format_duration(HOUR), "1 hour");
        assert_eq!(format_duration(30 * MINUTE), "30 minutes");
        assert_eq!(format_duration(5), "1 minute");
    }

    #[test]
    fn a_time_must_be_a_minute_to_a_year_ahead() {
        let now = 1_000_000;
        assert_eq!(check_send_at(now, now), SendAtCheck::Past);
        assert_eq!(check_send_at(now - 1, now), SendAtCheck::Past);
        assert_eq!(check_send_at(now + 59_999, now), SendAtCheck::TooSoon);
        assert_eq!(check_send_at(now + MIN_LEAD_MS, now), SendAtCheck::Ok);
        assert_eq!(check_send_at(now + MAX_AHEAD_MS, now), SendAtCheck::Ok);
        assert_eq!(
            check_send_at(now + MAX_AHEAD_MS + 1, now),
            SendAtCheck::TooFar
        );
        assert_eq!(SendAtCheck::Ok.message(), None);
        assert_eq!(
            SendAtCheck::TooFar.message(),
            Some("At most one year ahead.")
        );
        assert_eq!(
            SendAtCheck::Past.message(),
            Some("Pick a time at least a minute from now.")
        );
    }

    #[test]
    fn refusals_for_a_long_delay_are_recognised() {
        // Synapse
        let synapse = json!({
            "errcode": "M_UNKNOWN",
            "error": "too long",
            "org.matrix.msc4140.errcode": "M_MAX_DELAY_EXCEEDED",
            "org.matrix.msc4140.max_delay": 86_400_000
        });
        assert_eq!(max_delay_exceeded(&synapse), Some(Some(86_400_000)));
        // The MSC
        let msc = json!({"errcode": "M_MAX_DELAY_EXCEEDED", "max_delay": 5000});
        assert_eq!(max_delay_exceeded(&msc), Some(Some(5000)));
        // tuwunel names no limit
        let tuwunel = json!({"errcode": "ORG.MATRIX.MSC4140_DELAY_TOO_LARGE", "error": "x"});
        assert_eq!(max_delay_exceeded(&tuwunel), Some(None));
        assert_eq!(
            max_delay_exceeded(&json!({"errcode": "M_LIMIT_EXCEEDED"})),
            None
        );
        assert_eq!(max_delay_exceeded(&json!({})), None);
        // A limit of zero is no limit.
        let zero = json!({"errcode": "M_MAX_DELAY_EXCEEDED", "max_delay": 0});
        assert_eq!(max_delay_exceeded(&zero), Some(None));
    }

    #[test]
    fn capabilities_name_the_limit() {
        let caps = json!({"m.delayed_events": {"max_delay_ms": 86_400_000, "max_scheduled": 100}});
        assert_eq!(max_delay_from_capabilities(&caps), Some(86_400_000));
        let unstable = json!({"org.matrix.msc4140.delayed_events": {"max_delay_ms": 7}});
        assert_eq!(max_delay_from_capabilities(&unstable), Some(7));
        assert_eq!(
            max_delay_from_capabilities(&json!({"m.delayed_events": {}})),
            None
        );
        assert_eq!(max_delay_from_capabilities(&json!({})), None);
    }

    #[test]
    fn the_server_list_is_read_in_both_shapes() {
        let item = |id: &str, ty: &str, since: u64, delay: u64| {
            json!({"delay_id": id, "room_id": "!r:x", "type": ty, "content": {"body": id},
                   "delay": delay, "running_since": since})
        };
        let synapse = json!({"delayed_events": [
            item("b", "m.room.message", 1000, 5000),
            item("a", "m.room.encrypted", 1000, 2000),
        ]});
        let parsed = parse_delayed_events(&synapse);
        assert_eq!(
            parsed
                .iter()
                .map(|e| e.delay_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(parsed[0].send_at_ms, 3000);
        assert!(!parsed[0].is_readable_message());
        assert!(parsed[1].is_readable_message());
        let msc = json!({"scheduled": [item("c", "m.room.message", 0, 10)]});
        assert_eq!(parse_delayed_events(&msc).len(), 1);
    }

    #[test]
    fn state_events_finished_and_broken_entries_are_left_out() {
        let good = json!({"delay_id": "ok", "room_id": "!r:x", "type": "m.room.message",
            "content": {}, "delay": 1, "running_since": 1});
        let mut state = good.clone();
        state["state_key"] = json!("");
        let mut finished = good.clone();
        finished["finalised_ts"] = json!(5);
        let mut other_type = good.clone();
        other_type["type"] = json!("m.reaction");
        let mut no_delay = good.clone();
        no_delay.as_object_mut().map(|o| o.remove("delay"));
        let mut no_content = good.clone();
        no_content["content"] = json!("text");
        let list =
            json!({"delayed_events": [state, finished, other_type, no_delay, no_content, good]});
        let parsed = parse_delayed_events(&list);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].delay_id, "ok");
        assert!(parse_delayed_events(&json!("nope")).is_empty());
        assert!(parse_delayed_events(&json!({})).is_empty());
    }

    #[test]
    fn only_local_messages_come_due_oldest_first() {
        let items = vec![
            record("late", Route::Local, 5000),
            record("early", Route::Local, 1000),
            record("future", Route::Local, 99_000),
            record("server", Route::Server, 1000),
        ];
        let due: Vec<_> = due_messages(&items, 5000)
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(due, ["early", "late"]);
        assert_eq!(next_due_in(&items, 5000), Some(0));
        assert_eq!(next_due_in(&items[2..], 5000), Some(94_000));
        assert_eq!(next_due_in(&items[3..], 5000), None);
        assert_eq!(next_due_in(&[], 5000), None);
    }

    #[test]
    fn late_means_more_than_two_minutes() {
        assert!(!was_sent_late(1000, 1000 + LATE_AFTER_MS));
        assert!(was_sent_late(1000, 1001 + LATE_AFTER_MS));
        // A clock that went back is not late.
        assert!(!was_sent_late(5000, 1000));
    }

    #[test]
    fn reconciling_drops_what_the_server_no_longer_has() {
        let items = vec![
            record("here", Route::Server, 50_000),
            record("sent", Route::Server, 50_000),
            record("fresh", Route::Server, 50_000),
            record("device", Route::Local, 50_000),
        ];
        let mut items = items;
        items[2].created_at_ms = 9000;
        let list = [
            server("delay-here", "!r:x", 50_000),
            server("other", "!r:x", 60_000),
        ];
        let result = reconcile_with_server(items, &list, 9000);
        let ids = |list: &[ScheduledMessage]| list.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&result.keep), ["here", "fresh", "device"]);
        assert_eq!(ids(&result.gone), ["sent"]);
        assert_eq!(result.others.len(), 1);
        assert_eq!(result.others[0].delay_id, "other");
    }

    #[test]
    fn unreadable_events_of_other_devices_stay_out_of_the_list() {
        let mut encrypted = server("enc", "!r:x", 1);
        encrypted.event_type = "m.room.encrypted".into();
        let own = record("mine", Route::Server, 1);
        let mut own_encrypted = server("delay-mine", "!r:x", 1);
        own_encrypted.event_type = "m.room.encrypted".into();
        let result = reconcile_with_server(vec![own], &[encrypted, own_encrypted], 0);
        assert_eq!(result.keep.len(), 1);
        assert!(result.gone.is_empty());
        assert!(result.others.is_empty());
    }

    #[test]
    fn rows_of_a_room_are_sorted_and_mixed() {
        let mut other_room = record("elsewhere", Route::Local, 1);
        other_room.room_id = "!other:x".into();
        let items = vec![
            record("b", Route::Local, 5000),
            record("a", Route::Server, 2000),
            other_room,
        ];
        let others = [
            server("theirs", "!r:x", 3000),
            server("not-here", "!other:x", 1),
        ];
        let rows = rows_in_room(&items, &others, "!r:x");
        assert_eq!(
            rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            ["a", "theirs", "b"]
        );
        assert!(rows[0].own && !rows[1].own);
        assert_eq!(rows[1].route, Route::Server);
        assert_eq!(rows[1].preview, "hi");
        assert!(rows_in_room(&items, &others, "!none:x").is_empty());
    }

    #[test]
    fn the_count_is_worded_in_singular_and_plural() {
        assert_eq!(count_label(1), "1 scheduled message");
        assert_eq!(count_label(3), "3 scheduled messages");
    }

    #[test]
    fn previews_are_the_first_line_shortened() {
        assert_eq!(
            message_preview(&json!({"body": "\n\n  hello  \nworld"}), 80),
            "hello"
        );
        assert_eq!(message_preview(&json!({"body": "abcdef"}), 6), "abcdef");
        assert_eq!(message_preview(&json!({"body": "abcdefg"}), 6), "abcde…");
        assert_eq!(message_preview(&json!({"body": "ab cdefg"}), 4), "ab…");
        assert_eq!(message_preview(&json!({"body": "ääääää"}), 4), "äää…");
        assert_eq!(message_preview(&json!({}), 80), "");
    }

    #[test]
    fn the_content_is_what_a_normal_send_makes() {
        let content = message_content("hello *you*".to_owned().into(), None).unwrap();
        assert_eq!(content["msgtype"], "m.text");
        assert_eq!(content["body"], "hello *you*");
        assert!(
            content["formatted_body"]
                .as_str()
                .unwrap()
                .contains("<em>you</em>")
        );
        assert!(content.get("m.relates_to").is_none());
    }

    #[test]
    fn a_reply_keeps_its_relation_and_notifies_the_author() {
        let reply = ScheduledReply {
            event_id: "$abc".into(),
            sender_id: "@bob:x".into(),
            sender: "Bob".into(),
            snippet: "hi".into(),
            thread_root: None,
        };
        let content = message_content("ok".to_owned().into(), Some(&reply)).unwrap();
        assert_eq!(content["m.relates_to"]["m.in_reply_to"]["event_id"], "$abc");
        assert_eq!(content["m.mentions"]["user_ids"][0], "@bob:x");
        assert!(content["m.relates_to"].get("rel_type").is_none());
        // An answer to a message in a thread is sent to the thread.
        let in_thread = ScheduledReply {
            thread_root: Some("$root".into()),
            ..reply.clone()
        };
        let content = message_content("ok".to_owned().into(), Some(&in_thread)).unwrap();
        assert_eq!(content["m.relates_to"]["rel_type"], "m.thread");
        assert_eq!(content["m.relates_to"]["event_id"], "$root");
        assert_eq!(content["m.relates_to"]["m.in_reply_to"]["event_id"], "$abc");
        // A broken event id sends a plain message instead of a broken one.
        let broken = ScheduledReply {
            event_id: "nonsense".into(),
            ..reply
        };
        let content = message_content("ok".to_owned().into(), Some(&broken)).unwrap();
        assert!(content.get("m.relates_to").is_none());
    }

    #[test]
    fn records_survive_the_file_and_stay_with_their_account() {
        let mut item = record("one", Route::Server, 5000);
        item.encrypted_ahead = true;
        item.reason = Some(RouteReason::Server);
        item.draft = ScheduledDraft {
            text: "hi @Bob".into(),
            mentions: vec![ScheduledMention {
                label: "@Bob".into(),
                target: "@bob:x".into(),
            }],
            reply: None,
        };
        let text = StoredSchedule::encode("@me:x", std::slice::from_ref(&item)).unwrap();
        let decode = |text: &str, user| StoredSchedule::decode(text.as_bytes(), user);
        assert_eq!(decode(&text, "@me:x").unwrap(), vec![item]);
        assert!(decode(&text, "@you:x").unwrap().is_empty());
        assert!(decode("{broken", "@me:x").is_err());
        assert!(decode("", "@me:x").is_err());
    }
}
