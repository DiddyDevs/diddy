//! The last message of a room, for the line under its name in the room list
//! and on the home page.
//!
//! The SDK works out which event that is for every room it syncs, from what is
//! stored already, and says when it changed. It passes over deleted messages,
//! reactions, messages without their keys and most state events; this module
//! only words what is left.

use matrix_sdk::latest_events::{LatestEventValue, LocalLatestEventValue};
use matrix_sdk::ruma::{OwnedUserId, UserId};
use serde_json::{Value, json};

use crate::inbox::{PreviewText, event_text};
use crate::trust::TrustWarning;
use crate::visible_text;

/// What a row says about the last message of its room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestMessage {
    /// The user wrote it.
    pub own: bool,
    /// Who wrote it, by their name in the room. `None` for the user's own
    /// messages and in direct chats, where the row says who it is.
    pub sender_name: Option<String>,
    /// When it was sent, in milliseconds since the epoch, to the minute: a row
    /// shows no more than that, and the copy that comes back from the server a
    /// moment after sending is then not news.
    pub at_ms: u64,
    pub text: PreviewText,
    /// It could not be sent.
    pub failed: bool,
    /// Why its encryption does not vouch for it.
    pub trust: Option<TrustWarning>,
}

/// How much of a message is kept: more than fits into the widest row.
const LINE_CHARS: usize = 160;
const MINUTE_MS: u64 = 60_000;

/// `text` on one line and not longer than a row can show, without characters
/// that could turn the rest of the row around.
fn one_line(text: &str) -> String {
    let mut line = String::new();
    let mut count = 0;
    for word in visible_text::clean(text).split_whitespace() {
        if count > 0 {
            line.push(' ');
            count += 1;
        }
        for c in word.chars() {
            if count >= LINE_CHARS {
                return line;
            }
            line.push(c);
            count += 1;
        }
    }
    line
}

/// The event with the content an edit gives it.
fn edited(mut event: Value) -> Value {
    let content = &event["content"];
    let replaces = content["m.relates_to"]["rel_type"] == "m.replace";
    if replaces && content["m.new_content"].is_object() {
        event["content"] = content["m.new_content"].clone();
    }
    event
}

/// What a row says about `event`, and who sent it. `None` for what is not a
/// message: joining a room is no news to the one who joined.
fn message_of(event: Value, own_user_id: &str) -> Option<(LatestMessage, OwnedUserId)> {
    if event.get("state_key").is_some() {
        return None;
    }
    let event = edited(event);
    let sender = UserId::parse(event.get("sender")?.as_str()?).ok()?;
    let sent = event
        .get("origin_server_ts")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let text = match event_text(&event, Some(own_user_id)) {
        PreviewText::Deleted => return None,
        PreviewText::Written(text) => match one_line(&text) {
            text if text.is_empty() => PreviewText::Message,
            text => PreviewText::Written(text),
        },
        PreviewText::Poll(question) => PreviewText::Poll(question.map(|text| one_line(&text))),
        PreviewText::File(name) => PreviewText::File(name.map(|text| one_line(&text))),
        // The name of the file says nothing about the picture.
        PreviewText::Photo(_) => PreviewText::Photo(None),
        other => other,
    };
    let message = LatestMessage {
        own: sender.as_str() == own_user_id,
        sender_name: None,
        at_ms: sent - sent % MINUTE_MS,
        text,
        failed: false,
        trust: None,
    };
    Some((message, sender))
}

/// A message that is still on its way, in the shape the server gives it.
fn local_event(value: &LocalLatestEventValue, own_user_id: &str) -> Value {
    let (content, kind) = value.content.raw();
    json!({
        "type": kind,
        "sender": own_user_id,
        "origin_server_ts": u64::from(value.timestamp.0),
        "content": content.deserialize_as_unchecked::<Value>().unwrap_or(Value::Null),
    })
}

/// What a row says about the SDK's latest event, and who sent it. Whether its
/// encryption vouches for it is for the caller to add.
pub(crate) fn read(
    value: &LatestEventValue,
    own_user_id: &UserId,
) -> Option<(LatestMessage, OwnedUserId)> {
    let own = own_user_id.as_str();
    match value {
        LatestEventValue::None | LatestEventValue::RemoteInvite { .. } => None,
        LatestEventValue::Remote(event) => {
            message_of(event.raw().deserialize_as_unchecked().ok()?, own)
        }
        LatestEventValue::LocalIsSending(value)
        | LatestEventValue::LocalHasBeenSent { value, .. } => {
            message_of(local_event(value, own), own)
        }
        LatestEventValue::LocalCannotBeSent(value) => {
            let (message, sender) = message_of(local_event(value, own), own)?;
            Some((
                LatestMessage {
                    failed: true,
                    ..message
                },
                sender,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::deserialized_responses::TimelineEvent;
    use matrix_sdk::ruma::events::AnyMessageLikeEventContent;
    use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
    use matrix_sdk::ruma::serde::Raw;
    use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, uint, user_id};
    use matrix_sdk_base::store::SerializableEventContent;

    use super::*;

    const ME: &str = "@me:x.org";

    fn event(kind: &str, content: Value) -> Value {
        json!({
            "type": kind,
            "event_id": "$a",
            "sender": "@mia:x.org",
            "origin_server_ts": 125_000,
            "content": content,
        })
    }

    fn text_of(kind: &str, content: Value) -> PreviewText {
        message_of(event(kind, content), ME).unwrap().0.text
    }

    fn written(body: &str) -> PreviewText {
        text_of("m.room.message", json!({"msgtype": "m.text", "body": body}))
    }

    #[test]
    fn a_message_becomes_one_short_line() {
        assert_eq!(
            written("two\n\nlines  and\ta tab "),
            PreviewText::Written("two lines and a tab".into())
        );
        let PreviewText::Written(long) = written(&"word ".repeat(400)) else {
            panic!("not text");
        };
        assert_eq!(long.chars().count(), LINE_CHARS);
        // Nothing in it can turn the row around.
        assert_eq!(written("a\u{202E}b"), PreviewText::Written("ab".into()));
    }

    #[test]
    fn a_line_shows_what_the_message_shows() {
        let formatted = |body: &str, html: &str| {
            let content = json!({
                "msgtype": "m.text", "body": body,
                "format": "org.matrix.custom.html", "formatted_body": html,
            });
            text_of("m.room.message", content)
        };
        assert_eq!(
            formatted("it is ||Dave||", "it is <span data-mx-spoiler>Dave</span>"),
            PreviewText::Written("it is [Spoiler]".into())
        );
        assert_eq!(
            formatted(
                "**Now** [Ava](https://matrix.to/#/@ava:x.org)",
                "<strong>Now</strong> <a href=\"https://matrix.to/#/@ava:x.org\">Ava</a>"
            ),
            PreviewText::Written("Now Ava".into())
        );
    }

    #[test]
    fn media_and_polls_are_named() {
        let media = |kind: &str| {
            text_of(
                "m.room.message",
                json!({"msgtype": kind, "body": "IMG_1.png"}),
            )
        };
        assert_eq!(media("m.image"), PreviewText::Photo(None));
        assert_eq!(media("m.video"), PreviewText::Video);
        assert_eq!(media("m.file"), PreviewText::File(Some("IMG_1.png".into())));
        let voice = json!({
            "msgtype": "m.audio", "body": "voice", "org.matrix.msc3245.voice": {}
        });
        assert_eq!(text_of("m.room.message", voice), PreviewText::Voice);
        assert_eq!(text_of("m.sticker", json!({})), PreviewText::Sticker);
        assert_eq!(
            text_of("org.matrix.msc4075.rtc.notification", json!({})),
            PreviewText::StartedCall
        );
    }

    #[test]
    fn an_edit_shows_the_new_text() {
        let edit = json!({
            "msgtype": "m.text", "body": "* new",
            "m.new_content": {"msgtype": "m.text", "body": "new"},
            "m.relates_to": {"rel_type": "m.replace", "event_id": "$old"},
        });
        assert_eq!(
            text_of("m.room.message", edit),
            PreviewText::Written("new".into())
        );
    }

    #[test]
    fn deleted_messages_and_state_events_are_no_message() {
        let mut deleted = event("m.room.message", json!({}));
        deleted["unsigned"] = json!({"redacted_because": {}});
        assert!(message_of(deleted, ME).is_none());
        let mut joined = event("m.room.member", json!({"membership": "join"}));
        joined["state_key"] = ME.into();
        assert!(message_of(joined, ME).is_none());
        assert!(message_of(json!({}), ME).is_none());
    }

    #[test]
    fn the_time_is_kept_to_the_minute() {
        let (message, sender) =
            message_of(event("m.room.message", json!({"body": "hi"})), ME).unwrap();
        assert_eq!(message.at_ms, 120_000);
        assert!(!message.own);
        assert_eq!(sender, "@mia:x.org");
    }

    #[test]
    fn sending_a_message_and_getting_it_back_look_the_same() {
        let own = user_id!("@me:x.org");
        let content =
            AnyMessageLikeEventContent::RoomMessage(RoomMessageEventContent::text_plain("hi"));
        let local = |at| LocalLatestEventValue {
            timestamp: MilliSecondsSinceUnixEpoch(at),
            content: SerializableEventContent::new(&content).unwrap(),
        };
        let sending = read(&LatestEventValue::LocalIsSending(local(uint!(61_000))), own);
        let remote = LatestEventValue::Remote(TimelineEvent::from_plaintext(
            Raw::new(&json!({
                "type": "m.room.message",
                "event_id": "$a",
                "sender": own,
                "origin_server_ts": 62_000,
                "content": {"msgtype": "m.text", "body": "hi"},
            }))
            .unwrap()
            .cast_unchecked(),
        ));
        assert_eq!(sending, read(&remote, own));
        assert!(sending.unwrap().0.own);

        let failed = LatestEventValue::LocalCannotBeSent(local(uint!(61_000)));
        assert!(read(&failed, own).unwrap().0.failed);
        assert!(read(&LatestEventValue::None, own).is_none());
    }
}
