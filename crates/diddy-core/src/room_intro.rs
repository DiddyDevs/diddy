//! What the top of a room's timeline says about the room itself: who made it
//! and when, which room it replaced and whether we may invite.

/// Read from the room's `m.room.create` event and power levels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomIntroInfo {
    /// Matrix ID of the room's creator.
    pub creator_id: Option<String>,
    /// Their display name, or the local part of their ID.
    pub creator_name: Option<String>,
    /// When the room was created, in milliseconds since the epoch.
    pub created_ms: Option<u64>,
    /// The room this one replaced after an upgrade.
    pub predecessor_room_id: Option<String>,
    /// The last event of the predecessor, where "Open Old Room" lands, if
    /// the `m.room.create` event names it.
    pub predecessor_event_id: Option<String>,
    /// We are in the predecessor already (it can be opened, not joined).
    pub predecessor_joined: bool,
    pub can_invite: bool,
}

/// The creator's name as the intro shows it: display name, else the local
/// part of the Matrix ID.
pub fn creator_label(display_name: Option<&str>, user_id: &str) -> String {
    match display_name.map(str::trim) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => crate::timeline::fallback_name(user_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creator_label_prefers_the_display_name() {
        assert_eq!(creator_label(Some("Ava"), "@ava:example.org"), "Ava");
        assert_eq!(creator_label(Some("  "), "@ava:example.org"), "ava");
        assert_eq!(creator_label(None, "@ava:example.org"), "ava");
    }
}
