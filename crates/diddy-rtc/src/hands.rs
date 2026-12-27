//! Raised hands and reactions (PROTOCOL 6).
//!
//! Both relate to the sender's own membership event. A hand is an annotation that stays until it
//! is redacted; every refresh of the membership gets a new event id, so the hand goes up again on
//! it. A reaction shows for a moment.

use std::collections::{BTreeMap, VecDeque};

use serde_json::json;

use crate::members::Member;
use crate::names;
use crate::port::{Outgoing, Place, Request, RoomEvent};

/// The reactions we offer, with the names others may pick a sound by.
pub const REACTIONS: &[(&str, &str)] = &[
    ("🎉", "celebration"),
    ("❤️", "affection"),
    ("👍", "approved"),
    ("😂", "delighted"),
    ("👏", "bravo"),
    ("😮", "astonished"),
    ("🙏", "grateful"),
    ("😢", "tearful"),
    ("🤔", "curious"),
    ("🔥", "sparked"),
    ("💯", "flawless"),
    ("👎", "rejected"),
    ("✅", "confirmed"),
    ("☕", "pause"),
    ("👋", "greeting"),
];

const ANNOTATION: &str = "m.reaction";
/// The raised hand, without the variation selector, which clients may leave out.
const HAND: &str = "\u{1f590}";
const VARIATION: char = '\u{fe0f}';
/// A reaction older than this is history.
const FRESH_MS: u64 = 10_000;
/// The most code points of one reaction; Unicode's longest emoji have ten.
const LONGEST_EMOJI: usize = 16;
const LONGEST_ID: usize = 255;
/// Bounds on what is remembered of others.
const MOST_HANDS: usize = 512;
const MOST_EVENTS_OF_A_MEMBER: usize = 32;
const MOST_REMEMBERED: usize = 128;

/// A raised hand of anybody, by the id of its event.
#[derive(Clone, Debug)]
struct Raised {
    sender: String,
    member_event: String,
    at_ms: u64,
}

/// A member over the refreshes of its membership.
#[derive(Clone, Debug, Default)]
struct Membership {
    /// Of its membership events, the current one last.
    events: Vec<String>,
    /// Since when its hand is up.
    hand_since_ms: Option<u64>,
}

/// Our own hand.
#[derive(Clone, Debug, Default)]
struct OwnHand {
    wanted: bool,
    /// The reaction that is up, and the membership event it is on.
    up: Option<(String, String)>,
    /// The membership event a reaction is on its way to.
    sending: Option<String>,
    /// The membership event that would not take one.
    refused: Option<String>,
    redact: VecDeque<String>,
}

/// The hands and reactions of one call.
#[derive(Clone, Debug)]
pub struct Hands {
    own_member: String,
    own_user: String,
    /// By user and member id: anybody can claim anybody else's member id.
    members: BTreeMap<(String, String), Membership>,
    raised: BTreeMap<String, Raised>,
    redacted: VecDeque<String>,
    reacted: VecDeque<String>,
    own: OwnHand,
}

impl Hands {
    pub fn new(own_member_id: String, own_user_id: String) -> Self {
        Self {
            own_member: own_member_id,
            own_user: own_user_id,
            members: BTreeMap::new(),
            raised: BTreeMap::new(),
            redacted: VecDeque::new(),
            reacted: VecDeque::new(),
            own: OwnHand::default(),
        }
    }

    /// Who is in the call now.
    pub fn members(&mut self, present: &[Member]) {
        let mut before = std::mem::take(&mut self.members);
        for member in present {
            let key = (member.user_id.clone(), member.id.clone());
            let mut known = before.remove(&key).unwrap_or_default();
            if known.events.last() != Some(&member.event_id) {
                if known.events.len() == MOST_EVENTS_OF_A_MEMBER {
                    known.events.remove(0);
                }
                known.events.push(member.event_id.clone());
            }
            self.members.insert(key, known);
        }
        self.look();
    }

    /// A message event of the room, or one of those related to a membership. Returns a reaction
    /// to show, as member id and emoji.
    pub fn event(&mut self, event: &RoomEvent, now_ms: u64) -> Option<(String, String)> {
        let relation = event.content.get("m.relates_to")?;
        let target = relation["event_id"]
            .as_str()
            .filter(|id| id.len() <= LONGEST_ID)?;
        if event.event_type == ANNOTATION {
            let hand = relation["rel_type"].as_str() == Some("m.annotation")
                && relation["key"]
                    .as_str()
                    .is_some_and(|key| key.trim_end_matches(VARIATION) == HAND);
            if hand {
                self.hand_up(
                    &event.event_id,
                    &event.sender,
                    target,
                    event.origin_server_ts,
                );
            }
            return None;
        }
        if event.event_type != names::REACTION
            || relation["rel_type"].as_str() != Some("m.reference")
            || now_ms.saturating_sub(event.origin_server_ts) > FRESH_MS
            || self.reacted.contains(&event.event_id)
        {
            return None;
        }
        let emoji = emoji(event.content["emoji"].as_str()?)?;
        let ((_, member_id), _) = self.members.iter().find(|((user, _), member)| {
            *user == event.sender && member.events.iter().any(|id| id == target)
        })?;
        let reaction = (member_id.clone(), emoji.to_owned());
        remember(&mut self.reacted, &event.event_id);
        Some(reaction)
    }

    /// An event was taken back.
    pub fn redacted(&mut self, event_id: &str) {
        remember(&mut self.redacted, event_id);
        self.raised.remove(event_id);
        if self.own.up.as_ref().is_some_and(|(id, _)| id == event_id) {
            // Somebody else took our hand down.
            self.own.up = None;
            self.own.wanted = false;
        }
        self.look();
    }

    /// We want our hand up or down.
    pub fn wish(&mut self, raised: bool) {
        self.own.wanted = raised;
        self.own.refused = None;
        if !raised && let Some((id, _)) = self.own.up.take() {
            self.take_down(id);
        }
        self.look();
    }

    /// What to ask for next about our own hand. The answer to a [`Request::Send`] goes to
    /// [`Self::sent`] or [`Self::not_sent`]; nobody waits for that to a redaction.
    pub fn next_request(&mut self) -> Option<Request> {
        if let Some(event_id) = self.own.redact.pop_front() {
            return Some(Request::Redact { event_id });
        }
        if !self.own.wanted || self.own.sending.is_some() {
            return None;
        }
        let own = (self.own_user.clone(), self.own_member.clone());
        let current = self.members.get(&own)?.events.last()?;
        if self.own.up.as_ref().is_some_and(|(_, on)| on == current)
            || self.own.refused.as_ref() == Some(current)
        {
            return None;
        }
        self.own.sending = Some(current.clone());
        Some(Request::Send(hand_event(current)))
    }

    /// Our hand reached the room.
    pub fn sent(&mut self, event_id: &str, now_ms: u64) {
        let Some(on) = self.own.sending.take() else {
            return;
        };
        if !self.own.wanted {
            self.take_down(event_id.to_owned());
        } else {
            let user = self.own_user.clone();
            self.hand_up(event_id, &user, &on, now_ms);
            // The new one is up before the old one goes, so the hand never drops in between.
            if let Some((old, _)) = self.own.up.replace((event_id.to_owned(), on)) {
                self.take_down(old);
            }
        }
        self.look();
    }

    /// Our hand could not be sent.
    pub fn not_sent(&mut self) {
        self.own.refused = self.own.sending.take();
        if self.own.up.is_none() {
            self.own.wanted = false;
        }
        self.look();
    }

    /// Since when this member's hand is up.
    pub fn raised_at(&self, user_id: &str, member_id: &str) -> Option<u64> {
        let ours = member_id == self.own_member && user_id == self.own_user;
        if ours && !self.own.wanted {
            return None;
        }
        let key = (user_id.to_owned(), member_id.to_owned());
        self.members.get(&key)?.hand_since_ms
    }

    fn take_down(&mut self, event_id: String) {
        remember(&mut self.redacted, &event_id);
        self.raised.remove(&event_id);
        self.own.redact.push_back(event_id);
    }

    fn hand_up(&mut self, event_id: &str, sender: &str, member_event: &str, at_ms: u64) {
        if event_id.len() > LONGEST_ID
            || sender.len() > LONGEST_ID
            || self.redacted.iter().any(|id| id == event_id)
            || self.raised.contains_key(event_id)
        {
            return;
        }
        if self.raised.len() == MOST_HANDS {
            // Room for the new one: the oldest goes, which is the least likely to be current.
            let oldest = self.raised.iter().min_by_key(|(_, hand)| hand.at_ms);
            if let Some(id) = oldest.map(|(id, _)| id.clone()) {
                self.raised.remove(&id);
            }
        }
        self.raised.insert(
            event_id.to_owned(),
            Raised {
                sender: sender.to_owned(),
                member_event: member_event.to_owned(),
                at_ms,
            },
        );
        self.look();
    }

    /// Works out whose hand is up, and since when.
    fn look(&mut self) {
        for ((user, _), member) in &mut self.members {
            let first = self
                .raised
                .values()
                .filter(|hand| hand.sender == *user && member.events.contains(&hand.member_event))
                .map(|hand| hand.at_ms)
                .min();
            member.hand_since_ms =
                first.map(|at| member.hand_since_ms.map_or(at, |since| since.min(at)));
        }
    }
}

/// The event that raises our hand on our membership `member_event`.
pub fn hand_event(member_event: &str) -> Outgoing {
    Outgoing {
        event_type: ANNOTATION.to_owned(),
        place: Place::Message,
        content: json!({
            "m.relates_to": {
                "rel_type": "m.annotation",
                "event_id": member_event,
                "key": "\u{1f590}\u{fe0f}",
            },
        }),
    }
}

/// A reaction of ours, on our membership `member_event`.
pub fn reaction_event(member_event: &str, emoji: &str, name: &str) -> Outgoing {
    Outgoing {
        event_type: names::REACTION.to_owned(),
        place: Place::Message,
        content: json!({
            "m.relates_to": { "rel_type": "m.reference", "event_id": member_event },
            "emoji": emoji,
            "name": name,
        }),
    }
}

/// What the sender chose, if it can pass as one symbol.
fn emoji(sent: &str) -> Option<&str> {
    let sent = sent.trim();
    let fits = sent.chars().take(LONGEST_EMOJI + 1).count() <= LONGEST_EMOJI;
    let plain = !sent.chars().any(|c| c.is_control() || c.is_whitespace());
    (!sent.is_empty() && fits && plain).then_some(sent)
}

fn remember(list: &mut VecDeque<String>, id: &str) {
    if list.len() == MOST_REMEMBERED {
        list.pop_front();
    }
    list.push_back(id.to_owned());
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::members::Format;
    use crate::port::Origin;

    const ME: &str = "@me:example.org";
    const BOB: &str = "@bob:example.org";

    fn member(id: &str, user: &str, event_id: &str) -> Member {
        Member {
            id: id.into(),
            user_id: user.into(),
            device_id: None,
            format: Format::State,
            event_id: event_id.into(),
            slot_id: names::ROOM_SLOT.into(),
            joined_at_ms: 0,
            expires_at_ms: None,
            transports: Vec::new(),
            intent: None,
            key_type: names::STATE_KEY,
        }
    }

    fn event(id: &str, sender: &str, at_ms: u64, out: Outgoing) -> RoomEvent {
        RoomEvent {
            event_id: id.into(),
            sender: sender.into(),
            event_type: out.event_type,
            state_key: None,
            origin_server_ts: at_ms,
            content: out.content,
            origin: Origin::Cleartext,
        }
    }

    fn with_bob(events: &str) -> Hands {
        let mut hands = Hands::new("me".into(), ME.into());
        hands.members(&[member("me", ME, "$mine"), member("bob", BOB, events)]);
        hands
    }

    #[test]
    fn a_hand_stays_over_a_refresh_and_goes_with_its_redaction() {
        let mut hands = with_bob("$bob1");
        assert_eq!(
            hands.event(&event("$h1", BOB, 5, hand_event("$bob1")), 5),
            None
        );
        assert_eq!(hands.raised_at(BOB, "bob"), Some(5));
        hands.members(&[member("bob", BOB, "$bob2")]);
        assert_eq!(hands.raised_at(BOB, "bob"), Some(5));
        // Raised again on the new event, and the old one redacted.
        hands.event(&event("$h2", BOB, 9, hand_event("$bob2")), 9);
        hands.redacted("$h1");
        assert_eq!(hands.raised_at(BOB, "bob"), Some(5));
        hands.redacted("$h2");
        assert_eq!(hands.raised_at(BOB, "bob"), None);
    }

    #[test]
    fn a_hand_may_arrive_before_the_member_or_after_its_redaction() {
        let mut hands = Hands::new("me".into(), ME.into());
        hands.event(&event("$h1", BOB, 5, hand_event("$bob1")), 5);
        hands.members(&[member("bob", BOB, "$bob1")]);
        assert_eq!(hands.raised_at(BOB, "bob"), Some(5));
        hands.redacted("$h2");
        hands.redacted("$h1");
        hands.event(&event("$h2", BOB, 7, hand_event("$bob1")), 7);
        assert_eq!(hands.raised_at(BOB, "bob"), None);
    }

    #[test]
    fn only_the_hand_on_ones_own_membership_counts() {
        let mut hands = with_bob("$bob1");
        hands.event(&event("$h1", "@eve:example.org", 5, hand_event("$bob1")), 5);
        assert_eq!(hands.raised_at(BOB, "bob"), None);
        let mut other_key = event("$h2", BOB, 5, hand_event("$bob1"));
        other_key.content["m.relates_to"]["key"] = json!("👍");
        hands.event(&other_key, 5);
        assert_eq!(hands.raised_at(BOB, "bob"), None);
        let mut bare = event("$h3", BOB, 5, hand_event("$bob1"));
        bare.content["m.relates_to"]["key"] = json!(HAND);
        hands.event(&bare, 5);
        assert_eq!(hands.raised_at(BOB, "bob"), Some(5));
    }

    #[test]
    fn a_fresh_reaction_of_the_member_is_told_once() {
        let mut hands = with_bob("$bob1");
        let reaction = event("$r", BOB, 100_000, reaction_event("$bob1", "🎉", "party"));
        assert_eq!(
            hands.event(&reaction, 110_000),
            Some(("bob".into(), "🎉".into()))
        );
        assert_eq!(hands.event(&reaction, 110_000), None);
        let mut old = reaction.clone();
        old.event_id = "$old".into();
        assert_eq!(hands.event(&old, 110_001), None);
        let others = event("$e", ME, 100_000, reaction_event("$bob1", "🎉", "party"));
        assert_eq!(hands.event(&others, 100_000), None);
    }

    #[test]
    fn hostile_reactions_are_dropped() {
        let mut hands = with_bob("$bob1");
        let long = "a\u{301}".repeat(100_000);
        for emoji in [
            json!(""),
            json!("  "),
            json!(long),
            json!("two words"),
            json!("\u{7}"),
            json!(1),
            Value::Null,
        ] {
            let mut reaction = event("$r", BOB, 0, reaction_event("$bob1", "x", "x"));
            reaction.content["emoji"] = emoji;
            assert_eq!(hands.event(&reaction, 0), None);
        }
        for content in [json!(null), json!([]), json!({ "m.relates_to": "$bob1" })] {
            let mut reaction = event("$r", BOB, 0, hand_event("$bob1"));
            reaction.content = content;
            assert_eq!(hands.event(&reaction, 0), None);
            assert_eq!(hands.raised_at(BOB, "bob"), None);
        }
    }

    #[test]
    fn every_offered_reaction_passes() {
        for (symbol, name) in REACTIONS {
            assert_eq!(emoji(symbol), Some(*symbol), "{name}");
        }
    }

    #[test]
    fn a_flood_of_hands_stays_bounded() {
        let mut hands = with_bob("$bob1");
        for n in 0..2 * MOST_HANDS {
            hands.event(
                &event(&format!("$h{n}"), BOB, n as u64, hand_event("$x")),
                0,
            );
        }
        assert_eq!(hands.raised.len(), MOST_HANDS);
    }
}
