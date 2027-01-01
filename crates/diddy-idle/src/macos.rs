//! `CGEventSourceSecondsSinceLastEventType` over any input event, and an activity of
//! `NSProcessInfo` to keep the display on.

// For the activity's token; see Cargo.toml.
#![allow(unsafe_code)]

use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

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

pub struct ScreenOn(Retained<ProtocolObject<dyn NSObjectProtocol>>);

// SAFETY: the token of an activity may be ended on any thread.
unsafe impl Send for ScreenOn {}

impl ScreenOn {
    pub fn new(reason: &str) -> Result<Self, String> {
        let options =
            NSActivityOptions::UserInitiated | NSActivityOptions::IdleDisplaySleepDisabled;
        let activity = NSProcessInfo::processInfo()
            .beginActivityWithOptions_reason(options, &NSString::from_str(reason));
        Ok(Self(activity))
    }
}

impl Drop for ScreenOn {
    fn drop(&mut self) {
        // SAFETY: the token is the one `beginActivityWithOptions_reason` returned, ended once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}
