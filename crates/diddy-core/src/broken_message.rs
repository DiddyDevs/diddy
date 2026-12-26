//! Messages the SDK cannot read. It refuses a whole event when one field has
//! the wrong type, such as a picture whose width is a text, which some bots
//! and bridges send. What is wrong is left out here and the rest is shown.

use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk::ruma::events::sticker::StickerEventContent;
use matrix_sdk_ui::timeline::{EventTimelineItem, TimelineItemContent};
use serde_json::Value;

use crate::timeline::{EventContent, MessageStyle, map_message_type};

/// A message the SDK could not read.
#[derive(Debug, PartialEq)]
pub(crate) struct BrokenMessage {
    pub content: EventContent,
    pub thread_root: Option<String>,
}

/// What can be shown of an event the SDK failed to read. `None` if the event is
/// fine or not one people would miss.
pub(crate) fn read(event: &EventTimelineItem) -> Option<BrokenMessage> {
    let TimelineItemContent::FailedToParseMessageLike { event_type, .. } = event.content() else {
        return None;
    };
    let content = event.original_json()?.get_field("content").ok()??;
    message(&event_type.to_string(), content)
}

fn message(event_type: &str, content: Value) -> Option<BrokenMessage> {
    if !matches!(event_type, "m.room.message" | "m.sticker") {
        return None;
    }
    let relation = &content["m.relates_to"];
    let related = relation["event_id"].as_str().map(str::to_owned);
    let thread_root = match relation["rel_type"].as_str() {
        // Its text is meant for another message.
        Some("m.replace") => return None,
        Some("m.thread") => related,
        _ => None,
    };
    let shown = if event_type == "m.sticker" {
        sticker(&content)
    } else {
        room_message(&content)
    };
    Some(BrokenMessage {
        content: shown.unwrap_or(EventContent::Unsupported),
        thread_root,
    })
}

fn room_message(content: &Value) -> Option<EventContent> {
    let message = serde_json::from_value::<RoomMessageEventContent>(repaired(content));
    if let Ok(message) = message {
        return Some(map_message_type(&message.msgtype, false));
    }
    let body = content["body"]
        .as_str()
        .filter(|body| !body.trim().is_empty())?;
    Some(EventContent::Message {
        style: MessageStyle::Text,
        body: body.to_owned(),
        formatted_html: None,
        edited: false,
    })
}

fn sticker(content: &Value) -> Option<EventContent> {
    let mut repaired = repaired(content);
    // Unlike that of a message, it has to be there.
    if repaired.get("info").is_none() {
        repaired["info"] = Value::Object(Default::default());
    }
    let sticker = serde_json::from_value::<StickerEventContent>(repaired).ok()?;
    Some(crate::media_message::map_sticker(
        &sticker.body,
        &sticker.info,
        &sticker.source.into(),
    ))
}

/// The fields that decide what a message shows, without those of a wrong type.
fn repaired(content: &Value) -> Value {
    let mut fields = serde_json::Map::new();
    for (key, value) in content.as_object().into_iter().flatten() {
        let fits = match key.as_str() {
            "msgtype" | "body" | "format" | "formatted_body" | "filename" | "url" | "geo_uri" => {
                value.is_string()
            }
            "file" => value.is_object(),
            _ => false,
        };
        if fits {
            fields.insert(key.clone(), value.clone());
        }
    }
    // One is nothing without the other.
    if !(fields.contains_key("format") && fields.contains_key("formatted_body")) {
        fields.remove("format");
        fields.remove("formatted_body");
    }
    fields
        .entry("body")
        .or_insert_with(|| Value::String(String::new()));
    if let Some(info) = content["info"].as_object() {
        let info = info
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), info_field(key, value)?)));
        fields.insert("info".into(), Value::Object(info.collect()));
    }
    Value::Object(fields)
}

/// One field of a file's `info`. Numbers may come as text or with a fraction.
fn info_field(key: &str, value: &Value) -> Option<Value> {
    /// The largest number JSON of Matrix may have.
    const MAX: f64 = 9_007_199_254_740_991.;
    match key {
        "mimetype" => value.is_string().then(|| value.clone()),
        "w" | "h" | "size" | "duration" => {
            let number = match value {
                Value::Number(number) => number.as_f64()?,
                Value::String(text) => text.trim().parse().ok()?,
                _ => return None,
            };
            (0. ..=MAX)
                .contains(&number)
                .then(|| Value::from(number.round() as u64))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn shown(content: Value) -> EventContent {
        message("m.room.message", content).expect("shown").content
    }

    fn text(body: &str) -> EventContent {
        EventContent::Message {
            style: MessageStyle::Text,
            body: body.into(),
            formatted_html: None,
            edited: false,
        }
    }

    #[test]
    fn a_picture_with_wrong_details_is_still_a_picture() {
        let size = |w: Value, h: Value| {
            let content = shown(json!({
                "msgtype": "m.image",
                "body": "cat.png",
                "url": "mxc://x.org/cat",
                "info": {"w": w, "h": h, "size": -1, "mimetype": null, "thumbnail_info": "big"},
            }));
            let EventContent::Media(media) = content else {
                panic!("{content:?}");
            };
            assert_eq!(media.filename, "cat.png");
            (media.width, media.height)
        };
        assert_eq!(size(json!("320"), json!(200.4)), (Some(320), Some(200)));
        assert_eq!(size(json!(-1), json!([])), (None, None));
        assert_eq!(size(json!("wide"), json!(1e300)), (None, None));
    }

    #[test]
    fn a_sticker_with_wrong_details_is_still_a_sticker() {
        for info in [json!("none"), json!({"w": "64"}), Value::Null] {
            let sticker = json!({"body": "wave", "url": "mxc://x.org/wave", "info": info});
            let shown = message("m.sticker", sticker).expect("shown").content;
            assert!(matches!(shown, EventContent::Media(_)), "{shown:?}");
        }
    }

    #[test]
    fn what_cannot_be_shown_as_meant_shows_its_text() {
        let html = json!({"msgtype": "m.text", "body": "hi", "formatted_body": 5, "format": 1});
        assert_eq!(shown(html), text("hi"));
        assert_eq!(shown(json!({"body": "no kind"})), text("no kind"));
        let no_address = json!({"msgtype": "m.image", "body": "cat.png", "url": 7});
        assert_eq!(shown(no_address), text("cat.png"));
        for nothing in [json!({}), json!({"body": " "}), json!("text"), Value::Null] {
            assert_eq!(shown(nothing), EventContent::Unsupported);
        }
    }

    #[test]
    fn a_reply_in_a_thread_stays_there_and_an_edit_is_no_message() {
        let related = |kind: &str| {
            let relation = json!({"rel_type": kind, "event_id": "$root"});
            message(
                "m.room.message",
                json!({"body": "x", "m.mentions": 1, "m.relates_to": relation}),
            )
        };
        assert_eq!(
            related("m.thread").unwrap().thread_root.as_deref(),
            Some("$root")
        );
        assert_eq!(related("m.other").unwrap().thread_root, None);
        assert_eq!(related("m.replace"), None);
    }

    #[test]
    fn other_events_stay_hidden() {
        assert_eq!(message("m.reaction", json!({"body": "x"})), None);
        assert_eq!(message("m.call.invite", json!({})), None);
    }
}
