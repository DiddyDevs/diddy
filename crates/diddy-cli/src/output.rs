//! Results for people. Programs get the JSON as it is.

use serde_json::Value;

use crate::events::{Event, EventKind};

/// The columns of a list, by the fields its entries have.
const COLUMNS: [&[&str]; 10] = [
    &["agent", "state"],
    &["name", "unread", "mentions", "id"],
    &["name", "role", "user_id"],
    &["name", "from", "id"],
    &["user_id", "server", "signed_in", "default", "id"],
    &["name", "members", "address"],
    &["name", "rooms", "id"],
    &["name", "user_id"],
    &["send_at_ms", "text", "id"],
    &["title", "window", "id"],
];

pub fn for_people(value: &Value) -> String {
    let mut text = match value {
        Value::Object(object) if object.is_empty() => "Done.".to_owned(),
        Value::Object(object) => {
            let list = [
                "messages",
                "notifications",
                "threads",
                "rooms",
                "members",
                "events",
            ]
            .iter()
            .find_map(|key| Some((*key, object.get(*key)?.as_array()?)));
            match list {
                Some((key, entries)) => {
                    let lines = |entry: fn(&Value) -> String| {
                        entries.iter().map(entry).collect::<Vec<_>>().join("\n")
                    };
                    let mut text = match key {
                        _ if entries.is_empty() => "Nothing.".to_owned(),
                        "messages" | "notifications" => lines(message),
                        "threads" => lines(thread),
                        _ => table(entries),
                    };
                    // A search on this device, which goes a stretch at a time.
                    if let Some(at) = object.get("searched_to_ms").and_then(at) {
                        text.push_str(&format!("\n\nSearched back to {at}."));
                    }
                    if let Some(count) = object.get("unreadable").and_then(Value::as_u64) {
                        text.push_str(&format!(
                            "\nNot searched, as their key is not here: {count}"
                        ));
                    }
                    let next = object.get("next").or_else(|| object.get("cursor"));
                    if let Some(next) = next.and_then(Value::as_str) {
                        text.push_str(&format!("\n\nMore: {next}"));
                    }
                    text
                }
                None if object.contains_key("event_id") && object.contains_key("sender_id") => {
                    message(value)
                }
                None => fields(object),
            }
        }
        Value::Array(entries) => table(entries),
        other => plain(other),
    };
    harmless(&mut text);
    text
}

/// One event as a line, as `event watch` prints it in a terminal.
pub fn event(event: &Event) -> String {
    let data = &event.data;
    let text = |key: &str| data.get(key).and_then(Value::as_str);
    let who = text("sender_name").or(text("sender_id")).unwrap_or("?");
    let room = event.room_name.as_deref().or(event.room_id.as_deref());
    let target = text("target").unwrap_or_default();
    let what = match event.kind {
        EventKind::Message => format!("{who}: {}", said(data)),
        EventKind::Reaction => format!(
            "{who} reacted {} to {target}",
            text("text").unwrap_or_default()
        ),
        EventKind::Edit => format!("{who} changed {target}: {}", said(data)),
        EventKind::Deletion => format!("{who} deleted {target}"),
        EventKind::Call if data["video"] == true => format!("{who} is calling with video"),
        EventKind::Call => format!("{who} is calling"),
        EventKind::CallEnded => "The call is over".to_owned(),
        EventKind::Invite => format!("{who} invites you to {}", room.unwrap_or("a room")),
        EventKind::SignedOut => format!("{} was signed out", event.account),
    };
    let mut parts = Vec::new();
    // Calls and invites come without a time.
    parts.extend(at_time(&data["timestamp_ms"], "%H:%M"));
    // An invite names its room itself.
    let room = room.filter(|_| event.kind != EventKind::Invite);
    parts.extend(room.map(str::to_owned));
    parts.push(what);
    let mut line = parts.join("  ").replace('\n', " ⏎ ");
    if event.gap {
        line.insert_str(0, "(some events may be missing)\n");
    }
    harmless(&mut line);
    line
}

/// What others wrote must not move the cursor or colour the terminal.
fn harmless(text: &mut String) {
    text.retain(|c| c == '\n' || !c.is_control());
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "-".to_owned(),
        Value::Bool(on) => if *on { "yes" } else { "no" }.to_owned(),
        Value::Array(list) if list.iter().all(|entry| !entry.is_object()) => {
            list.iter().map(plain).collect::<Vec<_>>().join(", ")
        }
        other => other.to_string(),
    }
}

fn fields(object: &serde_json::Map<String, Value>) -> String {
    let width = object.keys().map(|key| key.len()).max().unwrap_or(0);
    let lines = object
        .iter()
        .map(|(key, value)| format!("{:width$}  {}", key.replace('_', " "), plain(value)));
    lines.collect::<Vec<_>>().join("\n")
}

/// The local time of a number of milliseconds since the epoch.
fn at_time(ms: &Value, format: &str) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(ms.as_i64()?).ok()?;
    let at = jiff::ZonedDateTime::new(at, jiff::tz::TimeZone::system());
    Some(at.strftime(format).to_string())
}

/// Date and time.
fn at(ms: &Value) -> Option<String> {
    at_time(ms, "%Y-%m-%d %H:%M")
}

fn sender(message: &Value) -> &str {
    let text = |key: &str| message.get(key).and_then(Value::as_str);
    text("sender_name").or(text("sender_id")).unwrap_or("?")
}

/// What a message says, or what it is where it says nothing: `[cat.png] My cat`, `(unreadable)`.
fn said(message: &Value) -> String {
    let text = |key: &str| message.get(key).and_then(Value::as_str);
    let file = message["file"]["name"].as_str();
    let said = [
        file.map(|name| format!("[{name}]")),
        text("text").map(str::to_owned),
    ];
    let said: Vec<_> = said
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    if said.is_empty() {
        format!("({})", text("kind").unwrap_or("nothing"))
    } else {
        said.join(" ")
    }
}

fn message(message: &Value) -> String {
    let text = |key: &str| message.get(key).and_then(Value::as_str);
    let who = sender(message);
    let when = at(&message["timestamp_ms"]).unwrap_or_default();
    let id = text("event_id").unwrap_or_default();
    // Only a notification says whether it was read.
    let unread = if message["read"] == false { "* " } else { "" };
    let mut shown = format!("{unread}{when}  {who}  {id}");
    if let Some(room) = text("room_name") {
        shown.push_str(&format!("  in {room}"));
    }
    if message["edited"] == true {
        shown.push_str("  (edited)");
    }
    let said = said(message).replace('\n', "\n    ");
    shown.push_str(&format!("\n    {said}"));
    if let Some(id) = text("reply_to") {
        shown.push_str(&format!("\n    ↳ answers {id}"));
    }
    if let Some(id) = text("thread") {
        shown.push_str(&format!("\n    thread {id}"));
    }
    if let Some(reactions) = message["reactions"].as_object()
        && !reactions.is_empty()
    {
        let reactions: Vec<_> = reactions
            .iter()
            .map(|(emoji, count)| format!("{emoji} {count}"))
            .collect();
        shown.push_str(&format!("\n    {}", reactions.join("  ")));
    }
    if let Some(warning) = text("warning") {
        shown.push_str(&format!("\n    ! {warning}"));
    }
    shown
}

/// A thread: its first message, and how far it got.
fn thread(thread: &Value) -> String {
    let mut shown = message(&thread["root"]);
    let replies = thread["replies"].as_u64().unwrap_or(0);
    let noun = if replies == 1 { "reply" } else { "replies" };
    shown.push_str(&format!("\n    {replies} {noun}"));
    let latest = &thread["latest"];
    if latest.is_object() {
        shown.push_str(&format!(", the last by {}", sender(latest)));
        if let Some(at) = at(&latest["timestamp_ms"]) {
            shown.push_str(&format!(" at {at}"));
        }
    }
    shown
}

fn table(entries: &[Value]) -> String {
    let Some(first) = entries.first() else {
        return "Nothing.".to_owned();
    };
    let known = COLUMNS
        .iter()
        .find(|columns| columns.iter().all(|column| first.get(*column).is_some()));
    let Some(columns) = known else {
        let entries = entries.iter().map(|entry| match entry {
            Value::Object(object) => fields(object),
            other => plain(other),
        });
        return entries.collect::<Vec<_>>().join("\n\n");
    };
    let head: Vec<String> = columns
        .iter()
        .map(|c| c.replace('_', " ").to_uppercase())
        .collect();
    let mut rows = vec![head];
    rows.extend(entries.iter().map(|entry| {
        let cell = |column: &&str| plain(&entry[*column]).replace('\n', " ");
        columns.iter().map(cell).collect()
    }));
    let widths: Vec<usize> = (0..columns.len())
        .map(|i| {
            rows.iter()
                .map(|row| row[i].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |row: &Vec<String>| {
        let cells = row
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:width$}"));
        cells.collect::<Vec<_>>().join("  ").trim_end().to_owned()
    };
    rows.iter().map(line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn lists_are_tables() {
        let rooms = json!({ "rooms": [
            { "id": "!a:x", "name": "Lounge", "unread": 12, "mentions": 0 },
            { "id": "!b:x", "name": "B", "unread": 0, "mentions": 0 },
        ], "total": 2 });
        assert_eq!(
            for_people(&rooms),
            "NAME    UNREAD  MENTIONS  ID\nLounge  12      0         !a:x\nB       0       0         !b:x"
        );
        assert_eq!(for_people(&json!([])), "Nothing.");
        assert_eq!(for_people(&json!({})), "Done.");
    }

    #[test]
    fn messages_read_like_a_chat() {
        let page = json!({ "messages": [{
            "event_id": "$1", "sender_id": "@anna:x", "sender_name": "Anna", "kind": "image",
            "timestamp_ms": 0, "text": "two\nlines", "file": { "name": "cat.png" },
        }], "next": "t1" });
        let text = for_people(&page);
        assert!(
            text.contains("Anna  $1\n    [cat.png] two\n    lines"),
            "{text}"
        );
        assert!(text.ends_with("More: t1"));
    }

    #[test]
    fn a_message_shows_what_belongs_to_it() {
        let page = json!({ "messages": [{
            "event_id": "$2", "sender_id": "@anna:x", "timestamp_ms": 0, "text": "Yes",
            "room_name": "Lounge", "edited": true, "reply_to": "$1", "thread": "$0",
            "reactions": { "👍": 2, "🎉": 1 }, "warning": "Not encrypted",
        }] });
        let text = for_people(&page);
        assert!(
            text.ends_with(
                "@anna:x  $2  in Lounge  (edited)\n    Yes\n    ↳ answers $1\n    thread $0\n    👍 2  🎉 1\n    ! Not encrypted"
            ),
            "{text}"
        );
        let bare = json!({ "event_id": "$3", "sender_id": "@anna:x", "text": "x" });
        assert_eq!(for_people(&bare), "  @anna:x  $3\n    x");
        assert_eq!(for_people(&json!({ "messages": [] })), "Nothing.");
    }

    #[test]
    fn what_was_not_read_is_marked() {
        let entry = |read: bool| {
            let entry = json!({
                "event_id": "$1", "sender_id": "@anna:x", "room_name": "Lounge", "text": "Hi",
                "read": read,
            });
            for_people(&json!({ "notifications": [entry], "next": null }))
        };
        assert!(entry(false).starts_with("* "));
        assert!(!entry(true).starts_with('*'));
        assert!(entry(true).contains("  in Lounge\n    Hi"));
    }

    #[test]
    fn a_thread_says_how_far_it_got() {
        let page = |replies: u32| {
            let root = json!({ "event_id": "$1", "sender_id": "@anna:x", "text": "Lunch?" });
            let latest = json!({ "event_id": "$2", "sender_id": "@bob:x", "sender_name": "Bob" });
            for_people(&json!({ "threads": [
                { "root": root, "replies": replies, "latest": latest },
            ] }))
        };
        assert!(
            page(1).ends_with("Lunch?\n    1 reply, the last by Bob"),
            "{}",
            page(1)
        );
        assert!(page(2).ends_with("\n    2 replies, the last by Bob"));
        assert_eq!(for_people(&json!({ "threads": [] })), "Nothing.");
    }

    #[test]
    fn a_search_on_this_device_says_how_far_it_got() {
        let page = json!({
            "messages": [], "next": "local:t1", "searched_to_ms": 0, "unreadable": 3,
        });
        let text = for_people(&page);
        assert!(text.starts_with("Nothing.\n\nSearched back to "), "{text}");
        assert!(text.contains("key is not here: 3"));
        assert!(text.ends_with("More: local:t1"));
    }

    #[test]
    fn every_event_is_one_line() {
        let told = |kind, data: Value| {
            event(&Event {
                cursor: "a-1".into(),
                kind,
                account: "@me:x".into(),
                room_id: Some("!a:x".into()),
                room_name: Some("Lounge".into()),
                for_me: false,
                own: false,
                data,
                gap: false,
            })
        };
        let data = json!({ "sender_name": "Anna", "text": "two\nlines", "target": "$1" });
        for (kind, line) in [
            (EventKind::Message, "Lounge  Anna: two ⏎ lines"),
            (EventKind::Edit, "Lounge  Anna changed $1: two ⏎ lines"),
            (EventKind::Deletion, "Lounge  Anna deleted $1"),
            (EventKind::Call, "Lounge  Anna is calling"),
            (EventKind::CallEnded, "Lounge  The call is over"),
            (EventKind::Invite, "Anna invites you to Lounge"),
            (EventKind::SignedOut, "Lounge  @me:x was signed out"),
        ] {
            assert_eq!(told(kind, data.clone()), line);
        }
        let reaction = json!({ "sender_id": "@anna:x", "text": "👍", "target": "$1" });
        assert_eq!(
            told(EventKind::Reaction, reaction),
            "Lounge  @anna:x reacted 👍 to $1"
        );
        let video = json!({ "sender_name": "Anna", "video": true });
        assert_eq!(
            told(EventKind::Call, video),
            "Lounge  Anna is calling with video"
        );
        let hostile = json!({ "sender_name": "\u{1b}[31mEve", "kind": "unreadable" });
        assert_eq!(
            told(EventKind::Message, hostile),
            "Lounge  [31mEve: (unreadable)"
        );
    }

    #[test]
    fn a_gap_is_told_before_the_event() {
        let line = event(&Event {
            cursor: "a-1".into(),
            kind: EventKind::CallEnded,
            account: "@me:x".into(),
            room_id: None,
            room_name: None,
            for_me: false,
            own: false,
            data: Value::Null,
            gap: true,
        });
        assert_eq!(line, "(some events may be missing)\nThe call is over");
    }

    #[test]
    fn nobody_else_controls_the_terminal() {
        let text = for_people(&json!({ "name": "\u{1b}[31mred\u{7}" }));
        assert_eq!(text, "name  [31mred");
    }
}
