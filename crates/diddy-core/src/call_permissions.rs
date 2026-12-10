//! Who may call: which events a call needs, whether somebody's power level is
//! enough to send them, what the "Allow everybody to call" room setting
//! changes and which power levels new rooms get. Pure rules; the glue is in
//! `call.rs`, `room_settings.rs` and the room creation commands.

use std::collections::BTreeMap;

use diddy_call::event_types;
use matrix_sdk::ruma::events::room::power_levels::{RoomPowerLevels, UserPowerLevel};
use matrix_sdk::ruma::events::{MessageLikeEventType, StateEventType, TimelineEventType};
use matrix_sdk::ruma::{Int, RoomVersionId, UserId};
use serde_json::{Map, Value};

use crate::call::{JoinPlan, plan_join};

/// An event a call has to be able to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallEventType {
    /// Membership in the pre-2026 format, a state event.
    LegacyMember,
    /// The state event that opens a call in the current format.
    Slot,
    /// Membership in the current format, a (sticky) message event.
    Member,
}

impl CallEventType {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::LegacyMember => event_types::LEGACY_MEMBER,
            Self::Slot => event_types::slot(),
            Self::Member => event_types::member(),
        }
    }

    fn is_state(self) -> bool {
        !matches!(self, Self::Member)
    }

    /// The level the room asks for to send it.
    fn required(self, levels: &RoomPowerLevels) -> Int {
        if self.is_state() {
            levels.for_state(StateEventType::from(self.name()))
        } else {
            levels.for_message(MessageLikeEventType::from(self.name()))
        }
    }

    fn may_send(self, levels: &RoomPowerLevels, user: &UserId) -> bool {
        if self.is_state() {
            levels.user_can_send_state(user, StateEventType::from(self.name()))
        } else {
            levels.user_can_send_message(user, MessageLikeEventType::from(self.name()))
        }
    }

    /// The room's own entry for it, if it has one.
    fn entry(self, levels: &RoomPowerLevels) -> Option<Int> {
        levels
            .events
            .get(&TimelineEventType::from(self.name()))
            .copied()
    }
}

/// What a join has to send. A plan that announces is the one that starts the
/// call. Starting in the current format opens its slot; joining one does not.
pub(crate) fn needed_events(plan: JoinPlan) -> &'static [CallEventType] {
    use CallEventType::{LegacyMember, Member, Slot};
    match (plan.legacy_format, plan.announce) {
        (true, _) => &[LegacyMember],
        (false, true) => &[Slot, Member],
        (false, false) => &[Member],
    }
}

/// Why `user` may not do what `plan` does; `None` if they may.
pub(crate) fn call_denial(
    levels: &RoomPowerLevels,
    user: &UserId,
    plan: JoinPlan,
) -> Option<&'static str> {
    if needed_events(plan)
        .iter()
        .all(|event| event.may_send(levels, user))
    {
        None
    } else if plan.announce {
        Some("You need permission to start calls in this room.")
    } else {
        Some("You need permission to join calls in this room.")
    }
}

/// Whether somebody without any special level can start a call the way Diddy
/// starts one, and join a running one in either format.
pub(crate) fn everybody_may_call(levels: &RoomPowerLevels) -> bool {
    let join = |legacy_format| JoinPlan {
        legacy_format,
        announce: false,
    };
    [plan_join(None, false, false), join(true), join(false)]
        .into_iter()
        .flat_map(needed_events)
        .all(|event| event.required(levels) <= levels.users_default)
}

/// The `events` entries of `m.room.power_levels` to write so that everybody
/// may call (`allow`) or to go back to the room's defaults; `None` removes an
/// entry. Entries that already are as wanted are left out.
pub(crate) fn call_level_changes(
    levels: &RoomPowerLevels,
    allow: bool,
) -> Vec<(CallEventType, Option<Int>)> {
    use CallEventType::{LegacyMember, Member, Slot};
    // 0, or less in a room whose members have less than that.
    let everybody = levels.users_default.min(Int::from(0));
    [LegacyMember, Slot, Member]
        .into_iter()
        .filter_map(|event| {
            let entry = event.entry(levels);
            let wanted = if !allow {
                // Without the entry the room's default applies. If that still
                // lets everybody write the state, ask for a moderator.
                (event.is_state() && levels.state_default <= levels.users_default).then(|| {
                    let above = levels.users_default.saturating_add(Int::from(1));
                    above.max(Int::from(50))
                })
            } else if event.is_state() || event.required(levels) > levels.users_default {
                Some(everybody)
            } else {
                entry
            };
            (wanted != entry).then_some((event, wanted))
        })
        .collect()
}

/// The level `user` would need for `changes`, if theirs is too low: nobody may
/// change an entry that is above their own level, or set one above it.
pub(crate) fn level_missing_for(
    levels: &RoomPowerLevels,
    user: &UserId,
    changes: &[(CallEventType, Option<Int>)],
) -> Option<Int> {
    let UserPowerLevel::Int(own) = levels.for_user(user) else {
        // A room creator is above every level.
        return None;
    };
    changes
        .iter()
        .flat_map(|&(event, new)| [event.entry(levels), new])
        .flatten()
        .filter(|level| *level > own)
        .max()
}

/// Writes `changes` into the content of an `m.room.power_levels` event,
/// keeping everything else as it is.
pub(crate) fn apply_level_changes(content: &mut Value, changes: &[(CallEventType, Option<Int>)]) {
    let Some(content) = content.as_object_mut() else {
        return;
    };
    let events = content
        .entry("events")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(events) = events.as_object_mut() else {
        return;
    };
    for &(event, level) in changes {
        match level {
            Some(level) => {
                events.insert(event.name().to_owned(), i64::from(level).into());
            }
            None => {
                events.remove(event.name());
            }
        }
    }
}

/// The `events` of `power_level_content_override` for a room Diddy creates, so
/// that everybody in it can call, as Element Web sets up its rooms.
///
/// The server replaces its whole `events` map with this one, so the entries it
/// would have set itself are repeated here (Synapse's and tuwunel's defaults).
/// `version` is the room version the server creates by default, if known:
/// from version 12 on, only creators may upgrade the room by default.
pub(crate) fn new_room_event_levels(
    public: bool,
    version: Option<&RoomVersionId>,
) -> BTreeMap<TimelineEventType, Int> {
    let creator_power = version
        .and_then(RoomVersionId::rules)
        .is_some_and(|rules| rules.authorization.explicitly_privilege_room_creators);
    let mut levels = vec![
        ("m.room.name", 50),
        ("m.room.avatar", 50),
        ("m.room.canonical_alias", 50),
        ("m.room.history_visibility", 100),
        ("m.room.power_levels", 100),
        ("m.room.server_acl", 100),
        ("m.room.encryption", 100),
        ("m.room.tombstone", if creator_power { 150 } else { 100 }),
        (CallEventType::LegacyMember.name(), 0),
        (CallEventType::Slot.name(), 0),
    ];
    if public {
        // The public preset keeps strangers from ringing the whole room with
        // a 1:1 call.
        levels.push(("m.call.invite", 50));
    }
    levels
        .into_iter()
        .map(|(event, level)| (TimelineEventType::from(event), Int::from(level)))
        .collect()
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::events::room::power_levels::RoomPowerLevelsSource;
    use matrix_sdk::ruma::room_version_rules::AuthorizationRules;
    use matrix_sdk::ruma::{int, user_id};
    use serde_json::json;

    use super::*;
    use CallEventType::{LegacyMember, Member, Slot};

    /// The specification's defaults: members are 0, state changes need 50.
    fn levels() -> RoomPowerLevels {
        RoomPowerLevels::new(
            RoomPowerLevelsSource::None,
            &AuthorizationRules::V1,
            Vec::new(),
        )
    }

    fn me() -> &'static UserId {
        user_id!("@me:example.org")
    }

    fn plan(legacy_format: bool, announce: bool) -> JoinPlan {
        JoinPlan {
            legacy_format,
            announce,
        }
    }

    fn set(levels: &mut RoomPowerLevels, event: CallEventType, level: Int) {
        levels
            .events
            .insert(TimelineEventType::from(event.name()), level);
    }

    fn apply(levels: &mut RoomPowerLevels, changes: &[(CallEventType, Option<Int>)]) {
        for &(event, level) in changes {
            match level {
                Some(level) => set(levels, event, level),
                None => {
                    levels.events.remove(&TimelineEventType::from(event.name()));
                }
            }
        }
    }

    #[test]
    fn the_event_types_are_the_ones_on_the_wire() {
        assert_eq!(LegacyMember.name(), "org.matrix.msc3401.call.member");
        assert_eq!(Slot.name(), "org.matrix.msc4143.rtc.slot");
        assert_eq!(Member.name(), "org.matrix.msc4143.rtc.member");
    }

    #[test]
    fn each_format_needs_its_own_events() {
        assert_eq!(needed_events(plan(true, true)), [LegacyMember]);
        assert_eq!(needed_events(plan(true, false)), [LegacyMember]);
        assert_eq!(needed_events(plan(false, true)), [Slot, Member]);
        assert_eq!(needed_events(plan(false, false)), [Member]);
    }

    #[test]
    fn a_member_of_a_default_room_can_only_join_calls_in_the_current_format() {
        let levels = levels();
        let start = Some("You need permission to start calls in this room.");
        let join = Some("You need permission to join calls in this room.");
        assert_eq!(call_denial(&levels, me(), plan(true, true)), start);
        assert_eq!(call_denial(&levels, me(), plan(true, false)), join);
        assert_eq!(call_denial(&levels, me(), plan(false, true)), start);
        assert_eq!(call_denial(&levels, me(), plan(false, false)), None);
    }

    #[test]
    fn enough_power_or_an_open_event_lets_calls_through() {
        let mut admin = levels();
        admin.users.insert(me().to_owned(), int!(100));
        let mut open = levels();
        set(&mut open, LegacyMember, int!(0));
        for levels in [admin, open] {
            assert_eq!(call_denial(&levels, me(), plan(true, true)), None);
            assert_eq!(call_denial(&levels, me(), plan(true, false)), None);
        }

        let mut announcements = levels();
        announcements.events_default = int!(50);
        assert!(call_denial(&announcements, me(), plan(false, false)).is_some());
    }

    #[test]
    fn the_setting_follows_what_a_member_can_do() {
        let mut levels = levels();
        assert!(!everybody_may_call(&levels));
        // What Element sets in its rooms is enough.
        set(&mut levels, LegacyMember, int!(0));
        assert!(everybody_may_call(&levels));
        levels.events_default = int!(50);
        assert!(!everybody_may_call(&levels));
    }

    #[test]
    fn allowing_opens_the_state_events_and_leaves_the_rest() {
        let mut levels = levels();
        let changes = call_level_changes(&levels, true);
        assert_eq!(
            changes,
            [(LegacyMember, Some(int!(0))), (Slot, Some(int!(0)))]
        );
        apply(&mut levels, &changes);
        assert!(everybody_may_call(&levels));
        assert_eq!(call_level_changes(&levels, true), []);

        // Back to the default: the entries go.
        let back = call_level_changes(&levels, false);
        assert_eq!(back, [(LegacyMember, None), (Slot, None)]);
        apply(&mut levels, &back);
        assert!(!everybody_may_call(&levels));
        assert_eq!(call_level_changes(&levels, false), []);
    }

    #[test]
    fn allowing_also_opens_membership_where_members_may_not_post() {
        let mut levels = levels();
        levels.events_default = int!(50);
        let changes = call_level_changes(&levels, true);
        assert!(changes.contains(&(Member, Some(int!(0)))));
        apply(&mut levels, &changes);
        assert!(everybody_may_call(&levels));
        assert!(call_level_changes(&levels, false).contains(&(Member, None)));
    }

    #[test]
    fn restricting_works_where_the_default_lets_everybody_write_state() {
        let mut levels = levels();
        levels.state_default = int!(0);
        assert!(everybody_may_call(&levels));
        let changes = call_level_changes(&levels, false);
        assert_eq!(
            changes,
            [(LegacyMember, Some(int!(50))), (Slot, Some(int!(50)))]
        );
        apply(&mut levels, &changes);
        assert!(!everybody_may_call(&levels));
    }

    #[test]
    fn nobody_changes_levels_above_their_own() {
        let mut levels = levels();
        levels.users.insert(me().to_owned(), int!(50));
        let allow = call_level_changes(&levels, true);
        assert_eq!(level_missing_for(&levels, me(), &allow), None);

        set(&mut levels, LegacyMember, int!(100));
        let allow = call_level_changes(&levels, true);
        assert_eq!(level_missing_for(&levels, me(), &allow), Some(int!(100)));
    }

    #[test]
    fn writing_the_changes_keeps_everything_else() {
        let mut content = json!({
            "users": { "@me:example.org": 100 },
            "historical": 100,
            "events": { "m.room.name": 50, "org.matrix.msc4143.rtc.slot": 0 },
        });
        apply_level_changes(&mut content, &[(LegacyMember, Some(int!(0))), (Slot, None)]);
        assert_eq!(
            content,
            json!({
                "users": { "@me:example.org": 100 },
                "historical": 100,
                "events": { "m.room.name": 50, "org.matrix.msc3401.call.member": 0 },
            })
        );

        let mut empty = json!({});
        apply_level_changes(&mut empty, &[(LegacyMember, Some(int!(0)))]);
        assert_eq!(
            empty,
            json!({ "events": { "org.matrix.msc3401.call.member": 0 } })
        );
    }

    fn level(events: &BTreeMap<TimelineEventType, Int>, name: &str) -> Option<i64> {
        events
            .get(&TimelineEventType::from(name))
            .map(|level| i64::from(*level))
    }

    #[test]
    fn new_rooms_let_everybody_call_and_keep_the_server_defaults() {
        let events = new_room_event_levels(false, Some(&RoomVersionId::V11));
        assert_eq!(level(&events, LegacyMember.name()), Some(0));
        assert_eq!(level(&events, Slot.name()), Some(0));
        assert_eq!(level(&events, "m.room.power_levels"), Some(100));
        assert_eq!(level(&events, "m.room.encryption"), Some(100));
        assert_eq!(level(&events, "m.room.server_acl"), Some(100));
        assert_eq!(level(&events, "m.room.history_visibility"), Some(100));
        assert_eq!(level(&events, "m.room.name"), Some(50));
        assert_eq!(level(&events, "m.room.tombstone"), Some(100));
        assert_eq!(level(&events, "m.call.invite"), None);
        assert_eq!(
            level(&new_room_event_levels(true, None), "m.call.invite"),
            Some(50)
        );
    }

    #[test]
    fn only_creators_upgrade_rooms_of_version_12() {
        let tombstone = |version| level(&new_room_event_levels(false, version), "m.room.tombstone");
        assert_eq!(tombstone(Some(&RoomVersionId::V12)), Some(150));
        assert_eq!(tombstone(None), Some(100));
    }
}
