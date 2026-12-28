//! Keeps somebody in the call whose membership is gone from the room while their sound and
//! pictures still arrive (#909).
//!
//! A membership in the pre-2026 format, which one-to-one calls use, is room state that the
//! homeserver empties when a client has not reported for 30 seconds, for example after a stalled
//! request. The client puts it back at once, but until then the room looks as if they had hung
//! up, and a one-to-one call ends when the other one is gone. An emptied membership does not say
//! why, so the media decides: whoever hangs up stops sending it. A sticky membership says when
//! somebody left, so those are taken at their word.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::members::{self, Format, Member, Present};
use crate::port::{CallRoom, Now};

/// How long a membership may be missing while its media goes on. Afterwards the room is right.
pub const LONGEST: Duration = Duration::from_secs(30);

/// A member by user and member id, as anybody can claim anybody's member id.
pub type MemberName = (String, String);

pub fn name_of(member: &Member) -> MemberName {
    (member.user_id.clone(), member.id.clone())
}

/// Who was in the call, and since when their membership has been missing.
#[derive(Clone, Debug, Default)]
pub struct Hold {
    known: BTreeMap<MemberName, (Member, Option<Duration>)>,
}

impl Hold {
    /// The members of `room` as the call is to see them, with those of `sending` who are missing.
    /// With it, when to ask again because somebody is held no longer or a membership expires.
    pub fn view(
        &mut self,
        room: &CallRoom,
        sending: &BTreeSet<MemberName>,
        now: Now,
    ) -> (Vec<Member>, Option<Duration>) {
        // By the clock of whoever reads it, a membership without delayed events ends five minutes
        // after its last refresh. A clock that is a few minutes fast must not end the call of
        // somebody who is talking.
        let Present { mut members, .. } = members::present(room, 0);
        members.retain(|member| {
            member.expires_at_ms.is_none_or(|ends| now.wall_ms < ends)
                || sending.contains(&name_of(member))
        });
        let expiries = members.iter().filter_map(|member| member.expires_at_ms);
        let mut again = expiries
            .filter_map(|ends| ends.checked_sub(now.wall_ms).filter(|left| *left > 0))
            .min()
            .map(|left| now.running + Duration::from_millis(left));

        let present: BTreeSet<_> = members.iter().map(name_of).collect();
        for member in &members {
            if member.format == Format::State {
                self.known.insert(name_of(member), (member.clone(), None));
            }
        }
        self.known.retain(|name, (member, missing_since)| {
            if present.contains(name) {
                return true;
            }
            let ends = *missing_since.get_or_insert(now.running) + LONGEST;
            let held = sending.contains(name) && now.running < ends;
            if held {
                members.push(member.clone());
                again = Some(again.map_or(ends, |at| at.min(ends)));
            }
            held
        });
        members.sort_by(|a, b| {
            (a.joined_at_ms, &a.user_id, &a.device_id, &a.id).cmp(&(
                b.joined_at_ms,
                &b.user_id,
                &b.device_id,
                &b.id,
            ))
        });
        (members, again)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::names;
    use crate::port::{Origin, RoomEvent};

    fn room(content: Value) -> CallRoom {
        CallRoom {
            encrypted: true,
            events: vec![RoomEvent {
                event_id: "$ava".to_owned(),
                sender: "@ava:example.org".to_owned(),
                event_type: names::STATE_MEMBER.to_owned(),
                state_key: Some("_@ava:example.org_PHONE_m.call".to_owned()),
                origin_server_ts: 1_000_000,
                content,
                origin: Origin::Cleartext,
            }],
            joined: None,
        }
    }

    fn joined() -> CallRoom {
        room(json!({
            "application": "m.call", "call_id": "", "device_id": "PHONE", "expires": 300_000,
            "focus_active": { "type": "livekit" }, "foci_preferred": [],
        }))
    }

    fn ava() -> BTreeSet<MemberName> {
        let id = "@ava:example.org:PHONE".to_owned();
        BTreeSet::from([("@ava:example.org".to_owned(), id)])
    }

    fn at(secs: u64) -> Now {
        Now {
            running: Duration::from_secs(secs),
            wall_ms: 1_000_000 + secs * 1000,
        }
    }

    fn count(hold: &mut Hold, room: &CallRoom, sending: &BTreeSet<MemberName>, now: Now) -> usize {
        hold.view(room, sending, now).0.len()
    }

    #[test]
    fn a_membership_that_flickers_is_held_while_the_media_goes_on() {
        let mut hold = Hold::default();
        let (joined, empty) = (joined(), room(json!({})));
        assert_eq!(count(&mut hold, &joined, &ava(), at(1)), 1);
        let (held, again) = hold.view(&empty, &ava(), at(5));
        assert_eq!((held.len(), again), (1, Some(at(5).running + LONGEST)));
        // Back again: a later gap counts from its own start.
        count(&mut hold, &joined, &ava(), at(6));
        let again = hold.view(&empty, &ava(), at(20)).1;
        assert_eq!(again, Some(at(20).running + LONGEST));
        // Not without end, and not again afterwards.
        assert_eq!(count(&mut hold, &empty, &ava(), at(50)), 0);
        assert_eq!(count(&mut hold, &empty, &ava(), at(50)), 0);
    }

    #[test]
    fn whoever_hangs_up_is_gone_as_soon_as_the_media_is() {
        let mut hold = Hold::default();
        let empty = room(json!({}));
        count(&mut hold, &joined(), &ava(), at(0));
        assert_eq!(count(&mut hold, &empty, &BTreeSet::new(), at(1)), 0);
        // Their media from before does not bring them back.
        assert_eq!(count(&mut hold, &empty, &ava(), at(1)), 0);
    }

    #[test]
    fn a_fast_clock_does_not_end_the_membership_of_somebody_who_is_talking() {
        let mut hold = Hold::default();
        let silent = BTreeSet::new();
        let (_, again) = hold.view(&joined(), &silent, at(299));
        assert_eq!(again, Some(at(300).running));
        assert_eq!(count(&mut hold, &joined(), &ava(), at(600)), 1);
        assert_eq!(count(&mut hold, &joined(), &silent, at(600)), 0);
    }
}
