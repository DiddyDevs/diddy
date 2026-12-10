//! Commands for features of the previous client whose backend is still open.
//!
//! The UI already calls these (issue #45: the look matches the previous
//! client, so every control it shows is wired). Until the linked issue lands
//! each command fails with [`not_implemented`]; replace the body, keep the
//! signature. Request and result types are final, so the UI does not change.

use anyhow::anyhow;

use crate::service::{Core, CoreFuture};

/// Issue numbers of the open backends.
pub mod issue {
    pub const MESSAGE_SEARCH: u32 = 46;
    pub const CREATE_SPACE: u32 = 48;
    pub const NOTIFICATIONS_INBOX: u32 = 49;
}

/// The error every planned command returns. The text is shown to the user.
pub fn not_implemented(feature: &str, issue: u32) -> anyhow::Error {
    anyhow!("{feature} is not implemented yet (#{issue}).")
}

fn planned<T: Send + 'static>(feature: &'static str, issue: u32) -> CoreFuture<T> {
    Box::pin(async move { Err(not_implemented(feature, issue)) })
}

/// One message found by [`Core::search_messages`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub room_id: String,
    pub event_id: String,
    pub sender_id: String,
    pub sender_name: String,
    /// Milliseconds since the epoch.
    pub timestamp_ms: u64,
    /// Plain text around the match.
    pub snippet: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    /// Pass back to load the next page; `None` at the end.
    pub next_batch: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateSpaceRequest {
    pub name: String,
    pub topic: Option<String>,
    pub public: bool,
    /// Local part of the public address; only for public spaces.
    pub address: Option<String>,
}

impl Core {
    /// Searches message text, in one room or in all rooms (#46).
    pub fn search_messages(
        &self,
        _query: String,
        _room_id: Option<String>,
        _next_batch: Option<String>,
    ) -> CoreFuture<SearchResults> {
        planned("Message search", issue::MESSAGE_SEARCH)
    }

    /// Creates a space and returns its room id (#48).
    pub fn create_space(&self, _request: CreateSpaceRequest) -> CoreFuture<String> {
        planned("Creating a space", issue::CREATE_SPACE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_feature_and_the_issue() {
        let err = not_implemented("Message search", issue::MESSAGE_SEARCH);
        assert_eq!(
            err.to_string(),
            "Message search is not implemented yet (#46)."
        );
    }
}
