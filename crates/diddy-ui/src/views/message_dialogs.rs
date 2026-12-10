//! Wording and pure rules of the message dialogs: delete, report and view
//! source. The dialogs themselves are rendered by the workspace, which owns
//! the state they act on; the strings and rules live here so they can be
//! unit-tested, and match the previous client.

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
pub const COPY_LABEL: &str = "Copy";

/// The event JSON as shown in the view-source dialog: indented, so that its
/// structure can be read. Text that is not JSON is shown unchanged.
pub fn pretty_source(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| raw.to_owned()),
        Err(_) => raw.to_owned(),
    }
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

    #[test]
    fn source_is_indented_json() {
        assert_eq!(
            pretty_source(r#"{"type":"m.room.message","content":{"body":"hi"}}"#),
            "{\n  \"type\": \"m.room.message\",\n  \"content\": {\n    \"body\": \"hi\"\n  }\n}"
        );
    }

    #[test]
    fn source_that_is_not_json_is_shown_as_it_is() {
        assert_eq!(pretty_source("not json {"), "not json {");
    }
}
