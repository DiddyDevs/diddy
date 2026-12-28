//! The events a call writes into a room, as their types appear on the wire.
//! The homeserver checks power levels against exactly these, so they come from
//! where they are sent.

use diddy_rtc::names;

/// State event holding a device's membership in the pre-2026 format.
pub const LEGACY_MEMBER: &str = names::STATE_MEMBER;

/// State event that opens a call in the current (MSC4143) format.
pub fn slot() -> &'static str {
    names::SLOT.send
}

/// Sticky message event holding a device's membership in the current format.
pub fn member() -> &'static str {
    names::MEMBER.send
}
