//! "Close DM" (#501): takes a direct chat off the user's own list without
//! leaving it, like Discord. Leaving a direct chat in Matrix is final: the
//! next message from that person would start a new, empty room.
//!
//! The closed chats are kept in the account data `app.diddy.closed_dms`, so
//! every device of the account hides them, and the other person notices
//! nothing. Each one keeps the room's recency stamp at the time it was
//! closed: the chat shows up again once the server reports newer activity (a
//! new message), or when the user opens it again, which removes it.
//!
//! ```json
//! { "rooms": { "!dm:example.org": { "recency": 1234, "closed_ts": 1700000000000 } } }
//! ```

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::events::RoomSummary;

/// The global account data event that lists the closed direct chats.
pub const CLOSED_DMS_TYPE: &str = "app.diddy.closed_dms";

/// A closed direct chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClosedMark {
    /// The room's recency stamp when it was closed; `None` when the server
    /// had sent none yet.
    pub recency: Option<u64>,
}

/// The closed direct chats by room ID.
pub type ClosedDms = BTreeMap<String, ClosedMark>;

/// The closed chats in the content of [`CLOSED_DMS_TYPE`]. Anything that is
/// not a room ID with an object is skipped.
pub fn parse_closed_dms(content: &Value) -> ClosedDms {
    let Some(rooms) = content.get("rooms").and_then(Value::as_object) else {
        return ClosedDms::new();
    };
    rooms
        .iter()
        .filter(|(room_id, _)| room_id.starts_with('!'))
        .filter_map(|(room_id, mark)| Some((room_id.clone(), parse_mark(mark)?)))
        .collect()
}

fn parse_mark(mark: &Value) -> Option<ClosedMark> {
    let fields = mark.as_object()?;
    Some(ClosedMark {
        recency: fields.get("recency").and_then(Value::as_u64),
    })
}

/// Whether a direct chat stays off the list: it was closed, and nothing newer
/// than the close has arrived since. A chat with a recency stamp now but none
/// when it was closed has had activity since.
pub fn is_hidden(mark: Option<&ClosedMark>, recency: Option<u64>) -> bool {
    let Some(mark) = mark else {
        return false;
    };
    match (recency, mark.recency) {
        (Some(now), Some(closed)) => now <= closed,
        (Some(_), None) => false,
        (None, _) => true,
    }
}

/// Marks the direct chats among `rooms` that are closed, see [`is_hidden`].
/// A room that is not a direct chat is never closed.
pub fn apply_closed(rooms: &mut [RoomSummary], closed: &ClosedDms) {
    for room in rooms {
        room.is_closed = room.is_direct && is_hidden(closed.get(&room.id), room.recency);
    }
}

/// `current` with `room_id` closed at `recency`. Marks that `visible_again`
/// says have shown up again are dropped, so the list does not grow forever;
/// other fields stay as they are.
pub fn close_content(
    current: &Value,
    room_id: &str,
    recency: Option<u64>,
    now_ms: u64,
    visible_again: impl Fn(&str, &ClosedMark) -> bool,
) -> Value {
    let mut fields = current.as_object().cloned().unwrap_or_default();
    let mut rooms = fields
        .get("rooms")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    rooms.retain(|id, mark| parse_mark(mark).is_none_or(|mark| !visible_again(id, &mark)));
    let mut mark = Map::new();
    if let Some(recency) = recency {
        mark.insert("recency".into(), recency.into());
    }
    mark.insert("closed_ts".into(), now_ms.into());
    rooms.insert(room_id.to_owned(), Value::Object(mark));
    fields.insert("rooms".into(), Value::Object(rooms));
    Value::Object(fields)
}

/// `current` without `room_id`; `None` when it is not closed, so there is
/// nothing to write.
pub fn reopen_content(current: &Value, room_id: &str) -> Option<Value> {
    let mut fields = current.as_object()?.clone();
    let mut rooms = fields.get("rooms").and_then(Value::as_object)?.clone();
    rooms.remove(room_id)?;
    fields.insert("rooms".into(), Value::Object(rooms));
    Some(Value::Object(fields))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn mark(recency: Option<u64>) -> ClosedMark {
        ClosedMark { recency }
    }

    #[test]
    fn parses_room_ids_with_their_stamp() {
        let content = json!({
            "rooms": {
                "!a:x": { "recency": 12, "closed_ts": 1 },
                "!b:x": { "closed_ts": 2 },
                "!c:x": "broken",
                "#alias:x": { "recency": 3 },
            },
            "other": true,
        });
        let closed = parse_closed_dms(&content);
        assert_eq!(
            closed.into_iter().collect::<Vec<_>>(),
            [
                ("!a:x".to_owned(), mark(Some(12))),
                ("!b:x".to_owned(), mark(None)),
            ]
        );
        assert!(parse_closed_dms(&Value::Null).is_empty());
        assert!(parse_closed_dms(&json!({ "rooms": [] })).is_empty());
    }

    #[test]
    fn a_closed_chat_shows_again_after_newer_activity() {
        // Never closed.
        assert!(!is_hidden(None, Some(5)));
        assert!(!is_hidden(None, None));
        // Nothing new since the close.
        assert!(is_hidden(Some(&mark(Some(5))), Some(5)));
        assert!(is_hidden(Some(&mark(Some(5))), Some(4)));
        // A new message.
        assert!(!is_hidden(Some(&mark(Some(5))), Some(6)));
        // Closed before the server sent a stamp, active since.
        assert!(!is_hidden(Some(&mark(None)), Some(1)));
        // No stamp at all: stays closed.
        assert!(is_hidden(Some(&mark(None)), None));
        assert!(is_hidden(Some(&mark(Some(5))), None));
    }

    #[test]
    fn only_direct_chats_are_closed() {
        let room = |id: &str, is_direct: bool, recency: u64| RoomSummary {
            id: id.into(),
            is_direct,
            recency: Some(recency),
            ..RoomSummary::default()
        };
        let mut rooms = vec![
            room("!closed:x", true, 3),
            room("!new:x", true, 9),
            room("!room:x", false, 3),
            room("!open:x", true, 3),
        ];
        let closed: ClosedDms = ["!closed:x", "!new:x", "!room:x"]
            .into_iter()
            .map(|id| (id.to_owned(), mark(Some(3))))
            .collect();
        apply_closed(&mut rooms, &closed);
        let flags: Vec<bool> = rooms.iter().map(|room| room.is_closed).collect();
        assert_eq!(flags, [true, false, false, false]);
        // Opened again: nothing is closed any more.
        apply_closed(&mut rooms, &ClosedDms::new());
        assert!(rooms.iter().all(|room| !room.is_closed));
    }

    #[test]
    fn closing_adds_the_room_and_keeps_other_fields() {
        let current = json!({ "rooms": { "!old:x": { "recency": 1 } }, "other": 7 });
        let content = close_content(&current, "!dm:x", Some(42), 1000, |_, _| false);
        assert_eq!(
            content,
            json!({
                "rooms": {
                    "!old:x": { "recency": 1 },
                    "!dm:x": { "recency": 42, "closed_ts": 1000 },
                },
                "other": 7,
            })
        );
        // Without a stamp, and on empty account data.
        let content = close_content(&Value::Null, "!dm:x", None, 5, |_, _| false);
        assert_eq!(content, json!({ "rooms": { "!dm:x": { "closed_ts": 5 } } }));
        assert_eq!(parse_closed_dms(&content)["!dm:x"], mark(None));
    }

    #[test]
    fn closing_again_replaces_the_stamp_and_drops_chats_shown_again() {
        let current = json!({
            "rooms": {
                "!dm:x": { "recency": 1, "closed_ts": 1 },
                "!back:x": { "recency": 2 },
                "!still:x": { "recency": 3 },
            }
        });
        let content = close_content(&current, "!dm:x", Some(9), 50, |id, _| id == "!back:x");
        assert_eq!(
            content,
            json!({
                "rooms": {
                    "!dm:x": { "recency": 9, "closed_ts": 50 },
                    "!still:x": { "recency": 3 },
                }
            })
        );
    }

    #[test]
    fn reopening_removes_only_that_room() {
        let current = json!({
            "rooms": { "!dm:x": { "recency": 1 }, "!other:x": { "recency": 2 } },
            "other": "kept",
        });
        assert_eq!(
            reopen_content(&current, "!dm:x"),
            Some(json!({ "rooms": { "!other:x": { "recency": 2 } }, "other": "kept" }))
        );
        // Not closed: nothing to write.
        assert_eq!(reopen_content(&current, "!open:x"), None);
        assert_eq!(reopen_content(&Value::Null, "!dm:x"), None);
    }
}
