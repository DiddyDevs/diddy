//! Keeps somebody in the call whose membership is gone from the room while their sound and
//! pictures still arrive (#909).
//!
//! In the pre-2026 format, which one-to-one calls use, a membership is room state that the
//! homeserver empties when a client has not reported for 30 seconds, for example after a stalled
//! request. The client puts it back at once, but until then the room looks as if they had hung
//! up, and a one-to-one call ends when the other one is gone. An emptied membership does not say
//! why, so the media decides: whoever hangs up stops sending it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::Value;

/// How long a membership may be missing while its media goes on. Afterwards the room is right.
pub const LONGEST_HOLD: Duration = Duration::from_secs(30);

/// How far ahead the end of a membership is moved while its media arrives.
const LIFETIME_WHILE_SENDING_MS: u64 = 60 * 60 * 1000;

/// One call membership in the room state.
#[derive(Clone, Debug)]
pub struct Slot<E> {
    pub state_key: String,
    /// Whose it is, as the call names its members; `None` once it is emptied.
    pub member: Option<String>,
    pub event: E,
}

/// The room's memberships as the call is to see them.
#[derive(Clone, Debug)]
pub struct MembershipHold<E> {
    /// Who had a membership, by state key, and since when it has been missing.
    known: BTreeMap<String, Known<E>>,
}

#[derive(Clone, Debug)]
struct Known<E> {
    member: String,
    event: E,
    missing_since: Option<Duration>,
}

impl<E> Default for MembershipHold<E> {
    fn default() -> Self {
        Self {
            known: BTreeMap::new(),
        }
    }
}

impl<E: Clone> MembershipHold<E> {
    /// What the call hears of `state`, the whole room state, at the time `now`: also the last
    /// membership of those whose media still arrives (`sending`). With it, when to ask again
    /// because a hold ends.
    pub fn view(
        &mut self,
        state: Vec<Slot<E>>,
        sending: &BTreeSet<String>,
        now: Duration,
    ) -> (Vec<E>, Option<Duration>) {
        let mut seen = Vec::with_capacity(state.len());
        let mut present = BTreeSet::new();
        for slot in state {
            if let Some(member) = slot.member {
                present.insert(slot.state_key.clone());
                let known = Known {
                    member,
                    event: slot.event.clone(),
                    missing_since: None,
                };
                self.known.insert(slot.state_key, known);
            }
            seen.push(slot.event);
        }
        let mut ask_again: Option<Duration> = None;
        self.known.retain(|state_key, known| {
            if present.contains(state_key) {
                return true;
            }
            let ends = *known.missing_since.get_or_insert(now) + LONGEST_HOLD;
            let held = sending.contains(&known.member) && now < ends;
            if held {
                seen.push(known.event.clone());
                ask_again = Some(ask_again.map_or(ends, |at| at.min(ends)));
            }
            held
        });
        (seen, ask_again)
    }
}

/// The member a pre-2026 membership stands for, or `None` if it is emptied. The names are those
/// of `matrix_rtc_core::compat::room_state`.
pub fn member_of(sender: &str, content: &Value) -> Option<String> {
    let text = |key: &str| {
        content
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let device = text("device_id")?;
    Some(match text("membershipID") {
        Some(id) => id.to_owned(),
        None => format!("{sender}:{device}"),
    })
}

/// Moves the end of a membership whose media arrives ahead of our clock. Without delayed events
/// it ends 5 minutes after the last refresh, by the clock of whoever reads it, and one that is a
/// few minutes fast would drop somebody who is talking.
pub fn outlast_our_clock(content: &mut Value, sent_ms: u64, now_ms: u64) {
    let number = |key: &str| content.get(key).and_then(Value::as_u64);
    let joined_ms = number("created_ts").map_or(sent_ms, |created| created.min(sent_ms));
    let Some(expires) = number("expires") else {
        return;
    };
    let wanted = now_ms.saturating_sub(joined_ms) + LIFETIME_WHILE_SENDING_MS;
    if expires < wanted {
        content["expires"] = wanted.into();
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AVA: &str = "@ava:example.org:PHONE";

    fn slot(member: Option<&str>) -> Slot<&'static str> {
        Slot {
            state_key: "_@ava:example.org_PHONE".to_owned(),
            member: member.map(str::to_owned),
            event: if member.is_some() { "joined" } else { "empty" },
        }
    }

    fn sending(member: Option<&str>) -> BTreeSet<String> {
        member.map(str::to_owned).into_iter().collect()
    }

    #[test]
    fn a_membership_that_flickers_is_held_while_the_media_goes_on() {
        let mut hold = MembershipHold::default();
        let talking = sending(Some(AVA));
        let at = Duration::from_secs;
        assert_eq!(
            hold.view(vec![slot(Some(AVA))], &talking, at(1)),
            (vec!["joined"], None)
        );
        assert_eq!(
            hold.view(vec![slot(None)], &talking, at(5)),
            (vec!["empty", "joined"], Some(at(5) + LONGEST_HOLD))
        );
        // Back again: a later gap counts from its own start.
        hold.view(vec![slot(Some(AVA))], &talking, at(6));
        assert_eq!(
            hold.view(vec![slot(None)], &talking, at(20)).1,
            Some(at(20) + LONGEST_HOLD)
        );
        // Not without end, and not again afterwards.
        let over = at(20) + LONGEST_HOLD;
        assert_eq!(hold.view(vec![slot(None)], &talking, over).0, ["empty"]);
        assert_eq!(hold.view(vec![slot(None)], &talking, over).0, ["empty"]);
    }

    #[test]
    fn whoever_hangs_up_is_gone_as_soon_as_the_media_is() {
        let mut hold = MembershipHold::default();
        hold.view(vec![slot(Some(AVA))], &sending(Some(AVA)), Duration::ZERO);
        let gone = hold.view(vec![slot(None)], &sending(None), Duration::ZERO);
        assert_eq!(gone, (vec!["empty"], None));
        // Their media from before does not bring them back.
        let late = hold.view(vec![slot(None)], &sending(Some(AVA)), Duration::ZERO);
        assert_eq!(late.0, ["empty"]);
    }

    #[test]
    fn a_membership_names_its_member_like_the_sdk() {
        let sender = "@ava:example.org";
        let own_id = json!({ "device_id": "PHONE", "membershipID": "abc" });
        assert_eq!(member_of(sender, &own_id).as_deref(), Some("abc"));
        let by_device = json!({ "device_id": "PHONE", "membershipID": "" });
        assert_eq!(member_of(sender, &by_device).as_deref(), Some(AVA));
        assert_eq!(member_of(sender, &json!({})), None);
        assert_eq!(
            AVA,
            matrix_rtc_core::compat::room_state::participant_identity(sender, "PHONE")
        );
    }

    #[test]
    fn a_fast_clock_does_not_end_the_membership_of_somebody_who_is_talking() {
        const JOINED: u64 = 1_000_000;
        let mut content = json!({ "created_ts": JOINED, "expires": 300_000 });
        let ten_minutes_on = JOINED + 600_000;
        outlast_our_clock(&mut content, JOINED + 5, ten_minutes_on);
        let ends = JOINED + content["expires"].as_u64().unwrap_or_default();
        assert_eq!(ends, ten_minutes_on + LIFETIME_WHILE_SENDING_MS);

        // A longer one stays as it is, and so does one that states no end.
        let mut long = json!({ "created_ts": JOINED, "expires": 14_400_000 });
        outlast_our_clock(&mut long, JOINED, JOINED);
        assert_eq!(long["expires"], 14_400_000);
        let mut endless = json!({ "created_ts": JOINED });
        outlast_our_clock(&mut endless, JOINED, ten_minutes_on);
        assert_eq!(endless, json!({ "created_ts": JOINED }));
    }
}
