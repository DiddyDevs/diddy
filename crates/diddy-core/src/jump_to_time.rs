use anyhow::anyhow;
use matrix_sdk::ruma::api::client::room::get_event_by_timestamp::v1::Request;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, RoomId, UInt};

use crate::service::{Core, CoreFuture};

/// Why [`Core::event_at`] found nothing, as the dialog says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JumpFailure {
    /// The room has no event at or after the time.
    NoEvent,
    /// The homeserver has no `/timestamp_to_event`.
    Unsupported,
    RateLimited,
    /// The user may not read the room's history.
    Forbidden,
    Other(String),
}

impl JumpFailure {
    /// `status` is the HTTP status of the error response, if it had one.
    pub(crate) fn classify(
        kind: Option<&ErrorKind>,
        status: Option<u16>,
        description: &str,
    ) -> Self {
        // Reverse proxies may answer with a bare 429 before Matrix sees a
        // coded error.
        if status == Some(429) {
            return Self::RateLimited;
        }
        match kind {
            Some(ErrorKind::NotFound) => Self::NoEvent,
            Some(ErrorKind::Unrecognized) => Self::Unsupported,
            Some(ErrorKind::LimitExceeded(_)) => Self::RateLimited,
            Some(ErrorKind::Forbidden) => Self::Forbidden,
            // A server without the endpoint may answer without a Matrix
            // error code (reverse proxies, some lightweight servers).
            None if matches!(status, Some(404 | 405 | 501)) => Self::Unsupported,
            _ => Self::Other(description.to_owned()),
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::NoEvent => diddy_i18n::t!("There are no messages at or after this time.").into(),
            Self::Unsupported => {
                diddy_i18n::t!("Your homeserver does not support jumping to a time.").into()
            }
            Self::RateLimited => {
                diddy_i18n::t!("The server asks you to slow down. Try again in a moment.").into()
            }
            Self::Forbidden => {
                diddy_i18n::t!("You cannot read the history of this room at that time.").into()
            }
            Self::Other(description) => diddy_i18n::t!(
                "Could not jump to that time: {{reason}}",
                reason = description
            ),
        }
    }
}

impl Core {
    /// The ID of the first event of `room_id` at or after `at_ms`
    /// (milliseconds since the epoch). The error is worded for the user.
    pub fn event_at(&self, room_id: String, at_ms: u64) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room_id = RoomId::parse(&room_id)?;
            let ts = UInt::new(at_ms)
                .ok_or_else(|| anyhow!(diddy_i18n::t!("That time is out of range.")))?;
            let request = Request::since(room_id, MilliSecondsSinceUnixEpoch(ts));
            let response = client.send(request).await.map_err(|err| {
                let status = err
                    .as_client_api_error()
                    .map(|error| error.status_code.as_u16());
                tracing::warn!("timestamp_to_event failed: {err}");
                anyhow!(
                    JumpFailure::classify(err.client_api_error_kind(), status, &err.to_string())
                        .message()
                )
            })?;
            Ok(response.event_id.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_happened() {
        let classify =
            |kind: Option<ErrorKind>, status| JumpFailure::classify(kind.as_ref(), status, "boom");
        assert_eq!(
            classify(Some(ErrorKind::NotFound), Some(404)),
            JumpFailure::NoEvent
        );
        assert_eq!(
            classify(Some(ErrorKind::Unrecognized), Some(404)),
            JumpFailure::Unsupported
        );
        assert_eq!(classify(None, Some(404)), JumpFailure::Unsupported);
        assert_eq!(classify(None, Some(501)), JumpFailure::Unsupported);
        assert_eq!(classify(None, Some(429)), JumpFailure::RateLimited);
        assert_eq!(
            classify(Some(ErrorKind::Forbidden), Some(403)),
            JumpFailure::Forbidden
        );
        assert_eq!(
            classify(None, Some(500)),
            JumpFailure::Other("boom".to_owned())
        );
        assert_eq!(
            JumpFailure::NoEvent.message(),
            "There are no messages at or after this time."
        );
        assert_eq!(
            JumpFailure::Other("boom".to_owned()).message(),
            "Could not jump to that time: boom"
        );
    }
}
