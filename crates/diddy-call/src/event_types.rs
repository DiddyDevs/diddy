//! The events a call writes into a room, as their types appear on the wire.
//! The homeserver checks power levels against exactly these, so they come from
//! the SDK that sends them.

use matrix_rtc_core::{SLOT_EVENT_TYPE, wire_event_type};

/// State event holding a device's membership in the pre-2026 format.
pub use matrix_rtc_core::compat::STATE_MEMBER_EVENT_TYPE as LEGACY_MEMBER;

/// State event that opens a call in the current (MSC4143) format.
pub fn slot() -> &'static str {
    wire_event_type(SLOT_EVENT_TYPE)
}

/// Sticky message event holding a device's membership in the current format.
pub fn member() -> &'static str {
    wire_event_type("m.rtc.member")
}
