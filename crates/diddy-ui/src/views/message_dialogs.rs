//! Wording and pure rules of the message dialogs: delete, report and view
//! source. The dialogs themselves are rendered by the workspace, which owns
//! the state they act on; the strings and rules live here so they can be
//! unit-tested, and match the previous client.

use diddy_core::message_actions::{EventSource, MessageSource};
use serde_json::{Map, Value};

/// Title of the delete dialog.
pub const DELETE_TITLE: &str = "Delete Message";
/// The warning above the reason field.
pub const DELETE_WARNING: &str =
    "This action is irreversible! Are you sure that you want to delete this message?";
pub const DELETE_FAILED: &str = "Failed to delete message! Please try again.";

/// The label of the red confirm button of the delete dialog.
pub fn delete_button_label(deleting: bool) -> &'static str {
    if deleting { "Deleting..." } else { "Delete" }
}

pub const REPORT_TITLE: &str = "Report Message";
pub const REPORT_WARNING: &str =
    "Report this message to server, which may then notify the appropriate people to take action.";
pub const REPORT_FAILED: &str = "Failed to report message! Please try again.";
pub const REPORTED: &str = "Message has been reported to server.";

/// The label of the red confirm button of the report dialog.
pub fn report_button_label(reporting: bool) -> &'static str {
    if reporting { "Reporting..." } else { "Report" }
}

pub const SOURCE_TITLE: &str = "Source Code";
pub const COPY_LABEL: &str = "Copy All";

/// The text of the view-source dialog, laid out as the previous client lays
/// it out: an encrypted event as its decrypted and original form, and a
/// message that was edited as the message and each edit, all indented JSON.
pub fn source_text(source: &MessageSource) -> String {
    let value = if source.edits.is_empty() {
        event_value(&source.main)
    } else {
        let mut all = Map::new();
        all.insert("<== MAIN_EVENT ==>".into(), event_value(&source.main));
        for (index, edit) in source.edits.iter().enumerate() {
            all.insert(
                format!("<== REPLACEMENT_EVENT_{} ==>", index + 1),
                event_value(edit),
            );
        }
        Value::Object(all)
    };
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

fn event_value(event: &EventSource) -> Value {
    let decrypted = json_value(&event.decrypted);
    match &event.original {
        Some(original) => {
            let mut both = Map::new();
            both.insert("<== DECRYPTED_EVENT ==>".into(), decrypted);
            both.insert("<== ORIGINAL_EVENT ==>".into(), json_value(original));
            Value::Object(both)
        }
        None => decrypted,
    }
}

/// Text that is not JSON is kept as a string rather than dropped.
fn json_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_dialog_wording_matches_the_previous_client() {
        assert_eq!(DELETE_TITLE, "Delete Message");
        assert_eq!(
            DELETE_WARNING,
            "This action is irreversible! Are you sure that you want to delete this message?"
        );
        assert_eq!(delete_button_label(false), "Delete");
        assert_eq!(delete_button_label(true), "Deleting...");
    }

    #[test]
    fn report_dialog_wording_matches_the_previous_client() {
        assert_eq!(REPORT_TITLE, "Report Message");
        assert_eq!(report_button_label(false), "Report");
        assert_eq!(report_button_label(true), "Reporting...");
        assert_eq!(REPORTED, "Message has been reported to server.");
    }

    fn plain(json: &str) -> EventSource {
        EventSource {
            decrypted: json.into(),
            original: None,
        }
    }

    #[test]
    fn source_is_indented_json_in_the_event_s_own_key_order() {
        let source = MessageSource {
            main: plain(r#"{"type":"m.room.message","content":{"body":"hi"}}"#),
            edits: Vec::new(),
        };
        assert_eq!(
            source_text(&source),
            "{\n  \"type\": \"m.room.message\",\n  \"content\": {\n    \"body\": \"hi\"\n  }\n}"
        );
    }

    #[test]
    fn an_encrypted_event_shows_both_forms() {
        let source = MessageSource {
            main: EventSource {
                decrypted: r#"{"type":"m.room.message"}"#.into(),
                original: Some(r#"{"type":"m.room.encrypted"}"#.into()),
            },
            edits: Vec::new(),
        };
        assert_eq!(
            source_text(&source),
            "{\n  \"<== DECRYPTED_EVENT ==>\": {\n    \"type\": \"m.room.message\"\n  },\n  \"<== ORIGINAL_EVENT ==>\": {\n    \"type\": \"m.room.encrypted\"\n  }\n}"
        );
    }

    #[test]
    fn edits_follow_the_message_in_order() {
        let source = MessageSource {
            main: plain(r#"{"n":0}"#),
            edits: (1..=10)
                .map(|n| plain(&format!(r#"{{"n":{n}}}"#)))
                .collect(),
        };
        let text = source_text(&source);
        let keys: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("  \""))
            .map(|line| line.trim().split('"').nth(1).unwrap())
            .collect();
        assert_eq!(keys.len(), 11);
        assert_eq!(keys[0], "<== MAIN_EVENT ==>");
        assert_eq!(keys[1], "<== REPLACEMENT_EVENT_1 ==>");
        assert_eq!(keys[10], "<== REPLACEMENT_EVENT_10 ==>");
    }

    #[test]
    fn source_that_is_not_json_is_kept_as_text() {
        let source = MessageSource {
            main: plain("not json {"),
            edits: Vec::new(),
        };
        assert_eq!(source_text(&source), "\"not json {\"");
    }
}
