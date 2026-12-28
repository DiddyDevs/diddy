//! Incoming calls: which MSC4075 events ring or notify us, and when that
//! stops.
//!
//! What the events say is read by `diddy_rtc::ring`; when to ring for them is
//! decided here. Nothing in this module needs a client, a clock or a task; the
//! wiring is in `incoming_call_service.rs`.

use std::collections::{HashMap, VecDeque};
use web_time::SystemTime;

use diddy_call::CallMember;
use diddy_rtc::ring::{Notification, NotificationKind};

use crate::call::is_one_to_one;

/// Finished calls and withdrawals remembered so a redelivery or something that
/// arrives late does not ring again.
const REMEMBERED_INVITES: usize = 256;

/// A client may announce one call in both shapes of invitation, e.g. while
/// moving from `m.rtc.notification` to `m.rtc.invite`. Two invitations from the
/// same person to the same room this close together are one call.
const SAME_CALL_WINDOW_MS: u64 = 10_000;

/// How insistently an incoming call asks for attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncomingCallKind {
    /// Someone is calling us in a one-to-one chat: ring until answered,
    /// declined or expired.
    Ring,
    /// A call started in a room we are in: say so once.
    Notify,
}

/// A call we are being invited to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingCall {
    pub room_id: String,
    pub kind: IncomingCallKind,
    pub caller_id: String,
    /// Display name, or the Matrix ID of a caller without one.
    pub caller_name: String,
    pub caller_avatar_url: Option<String>,
    /// `None` in a direct chat, where the caller says it all.
    pub room_name: Option<String>,
    /// The caller started a video call.
    pub video: bool,
    /// When the invitation lapses. The core ends it then.
    pub expires_at: SystemTime,
}

/// Whether an invite should be shown: it is somebody else's (our own devices'
/// calls never ring us), it addresses us and it is still running. Returns when
/// it lapses.
pub(crate) fn live_invite_for_us(
    invite: &Notification,
    sender: &str,
    own_user_id: &str,
    origin_server_ts: u64,
    now_ms: u64,
) -> Option<u64> {
    if sender == own_user_id || !invite.mentions(own_user_id) {
        return None;
    }
    invite.expires_at_ms(origin_server_ts, now_ms)
}

/// Ring or notify. Only a two-person room ever rings, whatever the sender
/// asked for, so nobody can make a large room ring.
pub(crate) fn incoming_kind(
    requested: Option<NotificationKind>,
    is_direct: bool,
    active_members: u64,
) -> IncomingCallKind {
    let rings = match requested {
        Some(NotificationKind::Ring) => active_members <= 2,
        Some(NotificationKind::Notification) => false,
        None => is_one_to_one(is_direct, active_members),
    };
    if rings {
        IncomingCallKind::Ring
    } else {
        IncomingCallKind::Notify
    }
}

/// An invite that is ringing or being shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    pub event_id: String,
    /// When the invite reached the server, to recognise the same call
    /// announced twice.
    pub sent_at_ms: u64,
    /// Other invitations that turned out to be the same call. Declining has to
    /// answer them all, and any of them being withdrawn or declined elsewhere
    /// ends the call.
    pub also: Vec<String>,
    pub caller_id: String,
    pub kind: IncomingCallKind,
    /// The invitation says how to ring, as Element's clients write it. Diddy itself used to send
    /// calls in the current format without. Which format a call is in is up to its members; this
    /// is the best guess while none is seen.
    pub legacy_format: bool,
    /// Somebody has been seen in the call, so it emptying means it is over.
    /// An invite can arrive before the caller's membership does.
    pub others_seen: bool,
}

/// Why an incoming call stopped being offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndReason {
    /// Only a build with call support can join.
    #[cfg_attr(
        not(any(feature = "livekit", target_family = "wasm")),
        allow(dead_code)
    )]
    Joined,
    Declined,
    Dismissed,
    Expired,
    CallEnded,
    AnsweredElsewhere,
}

/// The incoming calls on offer, at most one per room.
#[derive(Clone, Debug, Default)]
pub(crate) struct PendingCalls {
    active: HashMap<String, Pending>,
    /// Calls that are over.
    finished: VecDeque<Finished>,
    /// When whom took their invitations back, by the server's clock.
    withdrawals: VecDeque<Withdrawal>,
}

/// A call that is over.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Finished {
    /// It was on offer here.
    Offered { room_id: String, call: Pending },
    /// Declined on another device before its invitation arrived.
    Unseen { event_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Withdrawal {
    room_id: String,
    sender: String,
    at_ms: u64,
}

impl Pending {
    /// Every invitation event of this call, the one on offer first.
    pub fn event_ids(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.event_id.as_str()).chain(self.also.iter().map(String::as_str))
    }

    fn has_event(&self, event_id: &str) -> bool {
        self.event_ids().any(|id| id == event_id)
    }

    /// Whether `other` announces the call this one already announced.
    fn is_same_call(&self, other: &Pending) -> bool {
        self.caller_id == other.caller_id
            && self.sent_at_ms.abs_diff(other.sent_at_ms) <= SAME_CALL_WINDOW_MS
    }

    /// Whether `other` is this call's invitation in the other shape, which has
    /// not come yet. Somebody who hangs up and calls again at once sends the
    /// same shapes again, and that has to ring.
    fn awaits(&self, other: &Pending) -> bool {
        self.also.is_empty()
            && self.legacy_format != other.legacy_format
            && self.is_same_call(other)
    }
}

impl PendingCalls {
    /// Offers a call, replacing an older one in the room. `false` if this
    /// invite is already on offer or over, or announces a call that is.
    pub fn offer(&mut self, room_id: &str, pending: Pending) -> bool {
        if self.is_over(room_id, &pending) {
            return false;
        }
        if let Some(active) = self.active.get_mut(room_id) {
            if active.has_event(&pending.event_id) {
                return false;
            }
            if active.is_same_call(&pending) {
                active.also.push(pending.event_id);
                return false;
            }
            if active.sent_at_ms > pending.sent_at_ms {
                // It arrived late: the caller has moved on.
                self.finish(room_id, pending);
                return false;
            }
        }
        if let Some(old) = self.active.insert(room_id.to_owned(), pending) {
            self.finish(room_id, old);
        }
        true
    }

    /// Whether the call `pending` announces is over. Remembers the invite if
    /// that is news.
    fn is_over(&mut self, room_id: &str, pending: &Pending) -> bool {
        if self.withdrawals.iter().any(|withdrawal| {
            withdrawal.room_id == room_id
                && withdrawal.sender == pending.caller_id
                && withdrawal.at_ms >= pending.sent_at_ms
        }) {
            return true;
        }
        for finished in &mut self.finished {
            match finished {
                Finished::Offered {
                    room_id: room,
                    call,
                } if room == room_id => {
                    if call.has_event(&pending.event_id) {
                        return true;
                    }
                    if call.awaits(pending) {
                        call.also.push(pending.event_id.clone());
                        return true;
                    }
                }
                Finished::Unseen { event_id } if *event_id == pending.event_id => {
                    // Now we know what its other shape looks like.
                    *finished = Finished::Offered {
                        room_id: room_id.to_owned(),
                        call: pending.clone(),
                    };
                    return true;
                }
                Finished::Offered { .. } | Finished::Unseen { .. } => {}
            }
        }
        false
    }

    pub fn get(&self, room_id: &str) -> Option<&Pending> {
        self.active.get(room_id)
    }

    /// Ends the room's call; with `event_id`, only if that invite is still the
    /// one on offer.
    pub fn end(&mut self, room_id: &str, event_id: Option<&str>) -> Option<Pending> {
        if event_id.is_some_and(|id| self.get(room_id).is_none_or(|p| !p.has_event(id))) {
            return None;
        }
        let pending = self.active.remove(room_id)?;
        self.finish(room_id, pending.clone());
        Some(pending)
    }

    /// One of our other devices declined `invite_event_id`. Remembered even if
    /// the invite has not arrived yet.
    pub fn declined_elsewhere(&mut self, room_id: &str, invite_event_id: &str) -> Option<Pending> {
        let ended = self.end(room_id, Some(invite_event_id));
        if ended.is_none() {
            self.remember(Finished::Unseen {
                event_id: invite_event_id.to_owned(),
            });
        }
        ended
    }

    /// `sender` withdrew the invites they had sent by `at_ms`, the server's
    /// time. Remembered, as an invite can arrive after its withdrawal.
    pub fn withdrawn(&mut self, room_id: &str, sender: &str, at_ms: u64) -> Option<Pending> {
        if self.withdrawals.len() == REMEMBERED_INVITES {
            self.withdrawals.pop_front();
        }
        self.withdrawals.push_back(Withdrawal {
            room_id: room_id.to_owned(),
            sender: sender.to_owned(),
            at_ms,
        });
        let pending = self.get(room_id)?;
        if pending.caller_id != sender || pending.sent_at_ms > at_ms {
            return None;
        }
        self.end(room_id, None)
    }

    /// Who is in the room's call changed. Ends the offer if one of our other
    /// devices joined, or if everybody has left again.
    pub fn members_changed(
        &mut self,
        room_id: &str,
        members: &[CallMember],
        own_user_id: &str,
        own_device_id: &str,
    ) -> Option<EndReason> {
        let pending = self.active.get_mut(room_id)?;
        let answered = members.iter().any(|member| {
            member.user_id == own_user_id && member.device_id.as_deref() != Some(own_device_id)
        });
        let others = members.iter().any(|member| member.user_id != own_user_id);
        let reason = if answered {
            EndReason::AnsweredElsewhere
        } else if others {
            pending.others_seen = true;
            return None;
        } else if pending.others_seen {
            EndReason::CallEnded
        } else {
            return None;
        };
        self.end(room_id, None);
        Some(reason)
    }

    /// Forgets everything, e.g. on sign-out.
    pub fn clear(&mut self) {
        self.active.clear();
        self.finished.clear();
        self.withdrawals.clear();
    }

    fn finish(&mut self, room_id: &str, call: Pending) {
        self.remember(Finished::Offered {
            room_id: room_id.to_owned(),
            call,
        });
    }

    fn remember(&mut self, finished: Finished) {
        if self.finished.len() == REMEMBERED_INVITES {
            self.finished.pop_front();
        }
        self.finished.push_back(finished);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "@me:example.org";
    const BOB: &str = "@bob:example.org";
    const ROOM: &str = "!room:example.org";
    const NOW: u64 = 1_800_000_000_000;

    fn invite(sender_ts: u64, lifetime_ms: u64) -> Notification {
        Notification {
            kind: Some(NotificationKind::Ring),
            sender_ts,
            lifetime_ms,
            mentions_room: true,
            mentioned_users: Vec::new(),
            intent: None,
        }
    }

    #[test]
    fn only_live_invites_from_others_that_address_us_count() {
        let live = invite(NOW - 10_000, 30_000);
        assert_eq!(
            live_invite_for_us(&live, BOB, ME, NOW - 10_000, NOW),
            Some(NOW + 20_000)
        );
        // Another of our devices started the call.
        assert_eq!(live_invite_for_us(&live, ME, ME, NOW - 10_000, NOW), None);
        let mut for_someone_else = invite(NOW, 30_000);
        for_someone_else.mentions_room = false;
        for_someone_else.mentioned_users = vec!["@carol:example.org".into()];
        assert_eq!(
            live_invite_for_us(&for_someone_else, BOB, ME, NOW, NOW),
            None
        );
        // Delivered late by a sync that caught up.
        assert_eq!(
            live_invite_for_us(&invite(NOW - 60_000, 30_000), BOB, ME, NOW - 60_000, NOW),
            None
        );
    }

    #[test]
    fn only_two_person_rooms_ring() {
        use IncomingCallKind::{Notify, Ring};
        let ring = Some(NotificationKind::Ring);
        let notification = Some(NotificationKind::Notification);
        assert_eq!(incoming_kind(ring, true, 2), Ring);
        // The caller marked the room as direct, we have not.
        assert_eq!(incoming_kind(ring, false, 2), Ring);
        assert_eq!(incoming_kind(ring, true, 3), Notify);
        assert_eq!(incoming_kind(notification, true, 2), Notify);
        // An `m.rtc.invite` says neither.
        assert_eq!(incoming_kind(None, true, 2), Ring);
        assert_eq!(incoming_kind(None, false, 2), Notify);
        assert_eq!(incoming_kind(None, true, 5), Notify);
    }

    fn pending(event_id: &str) -> Pending {
        pending_at(event_id, NOW)
    }

    fn pending_at(event_id: &str, sent_at_ms: u64) -> Pending {
        Pending {
            event_id: event_id.into(),
            sent_at_ms,
            also: Vec::new(),
            caller_id: BOB.into(),
            kind: IncomingCallKind::Ring,
            legacy_format: false,
            others_seen: false,
        }
    }

    fn member(user: &str, device: &str) -> CallMember {
        CallMember {
            user_id: user.into(),
            device_id: Some(device.into()),
        }
    }

    #[test]
    fn an_invite_rings_once() {
        let mut calls = PendingCalls::default();
        assert!(calls.offer(ROOM, pending("$one")));
        assert!(!calls.offer(ROOM, pending("$one")), "redelivered");
        assert!(calls.end(ROOM, None).is_some());
        assert!(!calls.offer(ROOM, pending("$one")), "already over");
        assert!(calls.offer(ROOM, pending("$two")), "calling again");
    }

    #[test]
    fn a_call_announced_in_both_shapes_rings_once() {
        let mut calls = PendingCalls::default();
        assert!(calls.offer(ROOM, pending_at("$invite", NOW)));
        // The same caller's second event a moment later.
        assert!(!calls.offer(ROOM, pending_at("$notification", NOW + 400)));
        assert!(!calls.offer(ROOM, pending_at("$notification", NOW + 400)));
        assert_eq!(calls.get(ROOM).unwrap().event_id, "$invite");
        let ids: Vec<_> = calls.get(ROOM).unwrap().event_ids().collect();
        assert_eq!(ids, ["$invite", "$notification"]);
        // Declining it on another device by either name ends it, and neither
        // rings again afterwards.
        assert!(calls.declined_elsewhere(ROOM, "$notification").is_some());
        assert!(!calls.offer(ROOM, pending_at("$invite", NOW)));
        assert!(!calls.offer(ROOM, pending_at("$notification", NOW + 400)));
    }

    #[test]
    fn another_call_of_the_same_caller_rings_again() {
        let mut calls = PendingCalls::default();
        assert!(calls.offer(ROOM, pending_at("$one", NOW)));
        assert!(calls.offer(ROOM, pending_at("$two", NOW + SAME_CALL_WINDOW_MS + 1)));
        let mut other_caller = pending_at("$three", NOW + SAME_CALL_WINDOW_MS + 2);
        other_caller.caller_id = "@carol:example.org".into();
        assert!(calls.offer(ROOM, other_caller));
    }

    #[test]
    fn a_newer_invite_replaces_the_old_one() {
        let mut calls = PendingCalls::default();
        calls.offer(ROOM, pending("$one"));
        assert!(calls.offer(ROOM, pending_at("$two", NOW + 60_000)));
        // The first invite's expiry timer must not end the second.
        assert!(calls.end(ROOM, Some("$one")).is_none());
        assert!(calls.end(ROOM, Some("$two")).is_some());
    }

    #[test]
    fn declining_on_another_device_ends_it_even_before_it_arrives() {
        let mut calls = PendingCalls::default();
        calls.offer(ROOM, pending("$one"));
        assert!(calls.declined_elsewhere(ROOM, "$other").is_none());
        assert!(calls.declined_elsewhere(ROOM, "$one").is_some());
        assert!(calls.declined_elsewhere(ROOM, "$late").is_none());
        assert!(!calls.offer(ROOM, pending("$late")));
    }

    #[test]
    fn only_the_caller_can_withdraw() {
        let mut calls = PendingCalls::default();
        calls.offer(ROOM, pending("$one"));
        assert!(calls.withdrawn(ROOM, "@carol:example.org", NOW).is_none());
        assert!(calls.withdrawn(ROOM, BOB, NOW).is_some());
        assert!(calls.get(ROOM).is_none());
    }

    /// An invite whose key came late, read after what followed it.
    #[test]
    fn a_late_invite_does_not_bring_an_old_call_back() {
        let mut calls = PendingCalls::default();
        assert!(calls.withdrawn(ROOM, BOB, NOW + 5_000).is_none());
        assert!(!calls.offer(ROOM, pending_at("$one", NOW)), "hung up");
        assert!(calls.offer(ROOM, pending_at("$two", NOW + 6_000)));
        assert!(
            calls.withdrawn(ROOM, BOB, NOW + 5_000).is_none(),
            "the first call's withdrawal leaves the second alone"
        );
        let mut older = pending_at("$older", NOW - 60_000);
        older.caller_id = "@carol:example.org".into();
        assert!(!calls.offer(ROOM, older));
        assert_eq!(calls.get(ROOM).unwrap().event_id, "$two");
    }

    #[test]
    fn the_second_shape_of_a_call_that_is_over_stays_silent() {
        let legacy = |event_id: &str, sent_at_ms| Pending {
            legacy_format: true,
            ..pending_at(event_id, sent_at_ms)
        };
        let mut calls = PendingCalls::default();
        assert!(calls.offer(ROOM, pending_at("$invite", NOW)));
        assert!(calls.end(ROOM, None).is_some());
        assert!(!calls.offer(ROOM, legacy("$notification", NOW + 400)));
        // Hung up and called again within seconds.
        assert!(calls.offer(ROOM, legacy("$again", NOW + 5_000)));
        assert!(!calls.offer(ROOM, pending_at("$again-invite", NOW + 5_400)));
        assert!(calls.end(ROOM, None).is_some());
        // The same after a decline that overtook the invitation.
        let mut calls = PendingCalls::default();
        calls.declined_elsewhere(ROOM, "$invite");
        assert!(!calls.offer(ROOM, pending_at("$invite", NOW)));
        assert!(!calls.offer(ROOM, legacy("$notification", NOW + 400)));
    }

    #[test]
    fn it_ends_when_everybody_has_left() {
        let mut calls = PendingCalls::default();
        calls.offer(ROOM, pending("$one"));
        // The caller's membership has not arrived yet.
        assert_eq!(calls.members_changed(ROOM, &[], ME, "HERE"), None);
        assert_eq!(
            calls.members_changed(ROOM, &[member(BOB, "B")], ME, "HERE"),
            None
        );
        assert_eq!(
            calls.members_changed(ROOM, &[], ME, "HERE"),
            Some(EndReason::CallEnded)
        );
        assert!(calls.get(ROOM).is_none());
    }

    #[test]
    fn it_ends_when_another_of_our_devices_joins() {
        let mut calls = PendingCalls::default();
        calls.offer(ROOM, pending("$one"));
        let members = [member(BOB, "B"), member(ME, "PHONE")];
        assert_eq!(
            calls.members_changed(ROOM, &members, ME, "HERE"),
            Some(EndReason::AnsweredElsewhere)
        );
    }

    #[test]
    fn a_leftover_membership_of_this_device_changes_nothing() {
        let mut calls = PendingCalls::default();
        calls.offer(ROOM, pending("$one"));
        let members = [member(BOB, "B"), member(ME, "HERE")];
        assert_eq!(calls.members_changed(ROOM, &members, ME, "HERE"), None);
        assert!(calls.get(ROOM).is_some());
    }
}

#[cfg(test)]
mod spec;
