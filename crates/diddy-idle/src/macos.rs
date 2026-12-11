//! `CGEventSourceSecondsSinceLastEventType` over any input event.

use std::time::Duration;

use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};

/// `kCGAnyInputEventType`, which is `~0`.
const ANY_INPUT_EVENT: CGEventType = CGEventType(u32::MAX);

pub struct Source;

impl Source {
    pub fn new(_threshold: Duration) -> Result<Self, String> {
        Ok(Self)
    }

    pub fn is_idle(&self, threshold: Duration) -> Option<bool> {
        let seconds = CGEventSource::seconds_since_last_event_type(
            CGEventSourceStateID::CombinedSessionState,
            ANY_INPUT_EVENT,
        );
        // A negative or non-finite answer means the system could not say.
        (seconds.is_finite() && seconds >= 0.0).then_some(seconds >= threshold.as_secs_f64())
    }
}
