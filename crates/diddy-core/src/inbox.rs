//! The Notifications tab of the inbox: what `GET /notifications` lists.
//!
//! The previous client shows this list (mentions and keyword hits across
//! rooms, or every notifying message) in Inbox > Notifications, 24 per page,
//! with an "All Notifications" / "Mentions" toggle that maps to the server's
//! `only=highlight` filter. Only joined rooms are shown, like there. Grouping
//! by room is the view's job.
//!
//! The server sends events of encrypted rooms still encrypted; they are
//! decrypted locally when the keys are there, and say "Encrypted message"
//! otherwise.

use matrix_sdk::ruma::api::client::push::get_notifications;
use matrix_sdk::ruma::{UserId, push::Action, serde::Raw};
use matrix_sdk::{Room, RoomState};
use serde_json::Value;

use crate::message_actions::strip_reply_fallback;
use crate::service::{Core, CoreFuture};

/// Page size of the previous client's Notifications tab.
const PAGE_SIZE: u32 = 24;

/// One entry of [`NotificationFeed`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxNotification {
    pub room_id: String,
    pub room_name: String,
    pub event_id: String,
    pub sender_id: String,
    /// Display name in the room, else the localpart of the user id.
    pub sender_name: String,
    /// Milliseconds since the epoch (when the event was sent).
    pub timestamp_ms: u64,
    /// Plain text: the message body without reply fallback, or a short label
    /// ("Photo: cat.png", "Encrypted message", …) for anything else.
    pub body: String,
    /// The user has a read receipt at or after this event.
    pub is_read: bool,
    /// A mention or keyword hit (the push rule set the highlight tweak).
    pub is_highlight: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationFeed {
    /// Newest first, as the server lists them.
    pub notifications: Vec<InboxNotification>,
    /// Pass back as `from` to load the next page; `None` at the end.
    pub next_token: Option<String>,
}

impl Core {
    /// One page of the notifications inbox (#49). `from` is the previous
    /// page's `next_token`; `only_highlight` lists mentions and keyword hits
    /// only (the previous client's "Mentions" filter).
    pub fn notifications_feed(
        &self,
        from: Option<String>,
        only_highlight: bool,
    ) -> CoreFuture<NotificationFeed> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut request = get_notifications::v3::Request::new();
            request.from = from;
            request.limit = Some(PAGE_SIZE.into());
            request.only = only_highlight.then(|| "highlight".to_owned());
            let response = client.send(request).await?;

            let mut notifications = Vec::with_capacity(response.notifications.len());
            for notification in response.notifications {
                let Some(room) = client.get_room(&notification.room_id) else {
                    continue;
                };
                if room.state() != RoomState::Joined {
                    continue;
                }
                if let Some(item) = convert(&room, notification).await {
                    notifications.push(item);
                }
            }
            Ok(NotificationFeed {
                notifications,
                next_token: response.next_token.filter(|token| !token.is_empty()),
            })
        })
    }
}

async fn convert(
    room: &Room,
    notification: get_notifications::v3::Notification,
) -> Option<InboxNotification> {
    let mut event: Value = notification.event.deserialize_as_unchecked().ok()?;
    if event_type(&event) == "m.room.encrypted"
        && let Some(decrypted) = decrypt(room, &notification.event).await
    {
        event = decrypted;
    }
    let sender_id = event.get("sender").and_then(Value::as_str)?.to_owned();
    let sender_name = match UserId::parse(sender_id.as_str()) {
        Ok(user_id) => room
            .get_member_no_sync(&user_id)
            .await
            .ok()
            .flatten()
            .and_then(|member| member.display_name().map(str::to_owned)),
        Err(_) => None,
    };
    let room_name = room
        .display_name()
        .await
        .map_or_else(|_| room.room_id().to_string(), |name| name.to_string());
    build_notification(NotificationParts {
        room_id: notification.room_id.to_string(),
        room_name,
        event: &event,
        sender_name,
        is_read: notification.read,
        is_highlight: notification.actions.iter().any(Action::is_highlight),
    })
}

/// The decrypted event as JSON, or `None` without the keys.
async fn decrypt(room: &Room, raw: &Raw<impl Sized>) -> Option<Value> {
    let decrypted = room
        .decrypt_event(raw.cast_ref_unchecked(), None)
        .await
        .ok()?;
    if decrypted.kind.is_utd() {
        return None;
    }
    decrypted.raw().deserialize_as_unchecked().ok()
}

struct NotificationParts<'a> {
    room_id: String,
    room_name: String,
    event: &'a Value,
    sender_name: Option<String>,
    is_read: bool,
    is_highlight: bool,
}

/// `None` for an event without id or sender (a malformed server response).
fn build_notification(parts: NotificationParts<'_>) -> Option<InboxNotification> {
    let event = parts.event;
    let event_id = event.get("event_id").and_then(Value::as_str)?.to_owned();
    let sender_id = event.get("sender").and_then(Value::as_str)?.to_owned();
    let sender_name = parts
        .sender_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| localpart(&sender_id).to_owned());
    let timestamp_ms = event
        .get("origin_server_ts")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(InboxNotification {
        room_id: parts.room_id,
        room_name: parts.room_name,
        event_id,
        sender_id,
        sender_name,
        timestamp_ms,
        body: event_text(event),
        is_read: parts.is_read,
        is_highlight: parts.is_highlight,
    })
}

fn event_type(event: &Value) -> &str {
    event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// `@alice:example.org` → `alice`.
fn localpart(user_id: &str) -> &str {
    let rest = user_id.strip_prefix('@').unwrap_or(user_id);
    rest.split_once(':').map_or(rest, |(local, _)| local)
}

const POLL_START_TYPES: [&str; 2] = ["m.poll.start", "org.matrix.msc3381.poll.start"];

/// The plain text the inbox shows for an event, with the previous client's
/// labels for anything that is not text (`savedMessagePreview`,
/// `pollPreview`, `MessageDeletedContent`).
pub(crate) fn event_text(event: &Value) -> String {
    let kind = event_type(event);
    let redacted = event
        .get("unsigned")
        .and_then(|unsigned| unsigned.get("redacted_because"))
        .is_some();
    if redacted {
        return "This message has been deleted".into();
    }
    let content = event.get("content");
    if kind == "m.room.encrypted" {
        return "Encrypted message".into();
    }
    if kind == "m.sticker" {
        return "Sticker".into();
    }
    if POLL_START_TYPES.contains(&kind) {
        return match content.and_then(poll_question) {
            Some(question) => format!("📊 {question}"),
            None => "📊 Poll".into(),
        };
    }
    if kind != "m.room.message" {
        return format!("{kind} event");
    }
    let Some(content) = content else {
        return "Message".into();
    };
    let text = |key: &str| content.get(key).and_then(Value::as_str).unwrap_or_default();
    let body = text("body");
    let filename = text("filename");
    let name = if filename.is_empty() { body } else { filename };
    match text("msgtype") {
        "m.image" if !name.is_empty() => format!("Photo: {name}"),
        "m.image" => "Photo".into(),
        "m.video" => "Video".into(),
        "m.audio" if content.get("org.matrix.msc3245.voice").is_some() => "Voice message".into(),
        "m.audio" => "Audio".into(),
        "m.file" if !name.is_empty() => format!("File: {name}"),
        "m.file" => "File".into(),
        "m.location" => "Location".into(),
        _ => {
            let text = unwrap_matrix_to_links(strip_reply_fallback(body));
            let text = text.trim();
            if text.is_empty() {
                "Message".into()
            } else {
                text.to_owned()
            }
        }
    }
}

/// The question of a poll start event, in either content shape (MSC3381 as
/// Element sends it, or the stable `m.poll`).
fn poll_question(content: &Value) -> Option<String> {
    let block = ["m.poll", "m.poll.start", "org.matrix.msc3381.poll.start"]
        .iter()
        .find_map(|key| content.get(*key).filter(|block| block.is_object()))?;
    let question = block.get("question")?;
    let text = match question {
        Value::String(text) => Some(text.as_str()),
        Value::Object(_) => question
            .get("m.text")
            .and_then(Value::as_array)
            .and_then(|texts| {
                let plain = texts.iter().find(|text| {
                    text.get("mimetype")
                        .is_none_or(|mime| mime.as_str() == Some("text/plain"))
                });
                plain.or(texts.first())?.get("body")?.as_str()
            })
            .or_else(|| question.get("m.text").and_then(Value::as_str))
            .or_else(|| {
                question
                    .get("org.matrix.msc1767.text")
                    .and_then(Value::as_str)
            })
            .or_else(|| question.get("body").and_then(Value::as_str)),
        _ => None,
    }?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `[Lndr](https://matrix.to/#/@lndr:example.org)` → `Lndr`. Older Diddy iOS
/// builds and some bots put mentions into the plain body as Markdown links;
/// the previous client shows only the label (`unwrapMatrixToLinks`).
fn unwrap_matrix_to_links(text: &str) -> String {
    const TARGET: &str = "](https://matrix.to/#/";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        let link = after_open.find(TARGET).and_then(|label_end| {
            let label = &after_open[..label_end];
            let valid_label = !label.is_empty()
                && label.chars().count() <= 256
                && !label.contains(['[', ']', '\n']);
            let target = &after_open[label_end + TARGET.len()..];
            let close = target.find(')')?;
            let valid_target = close > 0
                && target[..close].chars().count() <= 512
                && !target[..close].contains(char::is_whitespace);
            (valid_label && valid_target).then(|| (label, label_end + TARGET.len() + close + 1))
        });
        match link {
            Some((label, consumed)) => {
                out.push_str(&rest[..open]);
                out.push_str(label);
                rest = &after_open[consumed..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after_open;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(content: Value) -> Value {
        json!({
            "type": "m.room.message",
            "event_id": "$event",
            "sender": "@alice:example.org",
            "origin_server_ts": 1_700_000_000_000_u64,
            "content": content,
        })
    }

    fn parts(event: &Value) -> NotificationParts<'_> {
        NotificationParts {
            room_id: "!room:example.org".into(),
            room_name: "General".into(),
            event,
            sender_name: Some("Alice".into()),
            is_read: false,
            is_highlight: true,
        }
    }

    #[test]
    fn converts_a_text_notification() {
        let event = message(json!({ "msgtype": "m.text", "body": "hi @bob" }));
        let item = build_notification(parts(&event)).expect("valid event");
        assert_eq!(
            item,
            InboxNotification {
                room_id: "!room:example.org".into(),
                room_name: "General".into(),
                event_id: "$event".into(),
                sender_id: "@alice:example.org".into(),
                sender_name: "Alice".into(),
                timestamp_ms: 1_700_000_000_000,
                body: "hi @bob".into(),
                is_read: false,
                is_highlight: true,
            }
        );
    }

    #[test]
    fn sender_without_display_name_shows_the_localpart() {
        let event = message(json!({ "msgtype": "m.text", "body": "x" }));
        for name in [None, Some("  ".to_owned())] {
            let item = build_notification(NotificationParts {
                sender_name: name,
                ..parts(&event)
            })
            .expect("valid event");
            assert_eq!(item.sender_name, "alice");
        }
        assert_eq!(localpart("@bob:example.org"), "bob");
        assert_eq!(localpart("odd"), "odd");
    }

    #[test]
    fn events_without_id_or_sender_are_skipped() {
        let mut event = message(json!({ "body": "x" }));
        event.as_object_mut().expect("object").remove("event_id");
        assert!(build_notification(parts(&event)).is_none());
        let mut event = message(json!({ "body": "x" }));
        event.as_object_mut().expect("object").remove("sender");
        assert!(build_notification(parts(&event)).is_none());
    }

    #[test]
    fn text_drops_the_reply_fallback_and_matrix_to_links() {
        let event = message(json!({
            "msgtype": "m.text",
            "body": "> <@bob:example.org> question\n\nthanks [Bob](https://matrix.to/#/@bob:example.org)!",
        }));
        assert_eq!(event_text(&event), "thanks Bob!");
        let empty = message(json!({ "msgtype": "m.text", "body": "  " }));
        assert_eq!(event_text(&empty), "Message");
    }

    #[test]
    fn media_and_other_events_get_labels() {
        let cases = [
            (
                json!({ "msgtype": "m.image", "body": "cat.png" }),
                "Photo: cat.png",
            ),
            (
                json!({ "msgtype": "m.image", "body": "caption", "filename": "cat.png" }),
                "Photo: cat.png",
            ),
            (json!({ "msgtype": "m.image", "body": "" }), "Photo"),
            (json!({ "msgtype": "m.video", "body": "v.mp4" }), "Video"),
            (json!({ "msgtype": "m.audio", "body": "a.ogg" }), "Audio"),
            (
                json!({ "msgtype": "m.audio", "body": "a.ogg", "org.matrix.msc3245.voice": {} }),
                "Voice message",
            ),
            (
                json!({ "msgtype": "m.file", "body": "doc.pdf" }),
                "File: doc.pdf",
            ),
            (
                json!({ "msgtype": "m.location", "body": "geo" }),
                "Location",
            ),
        ];
        for (content, label) in cases {
            assert_eq!(event_text(&message(content)), label);
        }
        assert_eq!(
            event_text(&json!({ "type": "m.room.encrypted", "content": {} })),
            "Encrypted message"
        );
        assert_eq!(
            event_text(&json!({ "type": "m.sticker", "content": { "body": "s" } })),
            "Sticker"
        );
        assert_eq!(
            event_text(&json!({ "type": "m.room.member", "content": {} })),
            "m.room.member event"
        );
        let mut redacted = message(json!({}));
        redacted["unsigned"] = json!({ "redacted_because": {} });
        assert_eq!(event_text(&redacted), "This message has been deleted");
    }

    #[test]
    fn polls_show_their_question() {
        let element = json!({
            "type": "org.matrix.msc3381.poll.start",
            "content": { "org.matrix.msc3381.poll.start": {
                "question": { "org.matrix.msc1767.text": "Pizza?" }, "answers": []
            } },
        });
        assert_eq!(event_text(&element), "📊 Pizza?");
        let stable = json!({
            "type": "m.poll.start",
            "content": { "m.poll": {
                "question": { "m.text": [{ "mimetype": "text/html", "body": "<b>x</b>" }, { "body": "Tea?" }] },
            } },
        });
        assert_eq!(event_text(&stable), "📊 Tea?");
        let broken = json!({ "type": "m.poll.start", "content": {} });
        assert_eq!(event_text(&broken), "📊 Poll");
    }

    #[test]
    fn only_matrix_to_links_are_unwrapped() {
        assert_eq!(
            unwrap_matrix_to_links("[a](https://example.org) [b](https://matrix.to/#/@b:x)"),
            "[a](https://example.org) b"
        );
        assert_eq!(
            unwrap_matrix_to_links("[[x](https://matrix.to/#/@x:y)"),
            "[x"
        );
        assert_eq!(
            unwrap_matrix_to_links("[a](https://matrix.to/#/has space)"),
            "[a](https://matrix.to/#/has space)"
        );
        assert_eq!(unwrap_matrix_to_links("no links ["), "no links [");
    }
}
