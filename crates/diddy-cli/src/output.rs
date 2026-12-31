//! Results for people. Programs get the JSON as it is.

use serde_json::Value;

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
            let list = ["messages", "rooms", "members", "events"]
                .iter()
                .find_map(|key| Some((*key, object.get(*key)?.as_array()?)));
            match list {
                Some((key, entries)) => {
                    let mut text = if key == "messages" {
                        entries.iter().map(message).collect::<Vec<_>>().join("\n")
                    } else {
                        table(entries)
                    };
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
    // What others wrote must not move the cursor or colour the terminal.
    text.retain(|c| c == '\n' || !c.is_control());
    text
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

fn message(message: &Value) -> String {
    let text = |key: &str| message.get(key).and_then(Value::as_str);
    let who = text("sender_name").or(text("sender_id")).unwrap_or("?");
    let when = message["timestamp_ms"]
        .as_i64()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map(|at| jiff::ZonedDateTime::new(at, jiff::tz::TimeZone::system()))
        .map(|at| at.strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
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
    let said = if said.is_empty() {
        format!("({})", text("kind").unwrap_or("nothing"))
    } else {
        said.join(" ").replace('\n', "\n    ")
    };
    let id = text("event_id").unwrap_or_default();
    format!("{when}  {who}  {id}\n    {said}")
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
    fn nobody_else_controls_the_terminal() {
        let text = for_people(&json!({ "name": "\u{1b}[31mred\u{7}" }));
        assert_eq!(text, "name  [31mred");
    }
}
