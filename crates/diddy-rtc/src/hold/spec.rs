//! A one-to-one call whose other side loses its membership, puts it back and hangs up, in every
//! order in which the room and the media tell of it.

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::names;
use crate::port::{Origin, RoomEvent};

const OTHER: &str = "@ava:example.org";
/// The clock moves in steps of a third of a hold.
const STEP: Duration = Duration::from_secs(10);
const LAPSES: u8 = 2;
const STEPS: u8 = 8;

struct TwoPeople;

#[derive(Clone, Debug)]
struct State {
    hold: Hold,
    /// Whether the room state has their membership.
    joined: bool,
    /// Whether their media arrives.
    media: bool,
    hung_up: bool,
    /// When to look again because a hold ends.
    ask_again: Option<Duration>,
    now: Duration,
    /// Since when the membership has been missing.
    missing_since: Option<Duration>,
    lapses: u8,
    steps: u8,
    /// Whether the call has them.
    in_call: bool,
    was_held: bool,
}

#[derive(Clone, Debug)]
enum Action {
    /// The homeserver empties the membership although they are there.
    Lapse,
    /// Their client puts it back.
    Return,
    HangUp,
    /// What they do on hanging up, one before the other or the other way round.
    MembershipGone,
    MediaGone,
    /// Time passes, but no hold ends unnoticed.
    Clock,
}

fn look(s: &mut State) {
    let content = if s.joined {
        serde_json::json!({
            "application": "m.call", "call_id": "", "device_id": "PHONE",
            "focus_active": { "type": "livekit" },
        })
    } else {
        serde_json::json!({})
    };
    let room = CallRoom {
        encrypted: false,
        events: vec![RoomEvent {
            event_id: "$member".to_owned(),
            sender: OTHER.to_owned(),
            event_type: names::STATE_MEMBER.to_owned(),
            state_key: Some("ava".to_owned()),
            origin_server_ts: 1,
            content,
            origin: Origin::Cleartext,
        }],
        joined: None,
    };
    let name = (OTHER.to_owned(), format!("{OTHER}:PHONE"));
    let sending = s.media.then_some(name).into_iter().collect();
    let now = Now {
        running: s.now,
        wall_ms: 1000,
    };
    let (seen, ask_again) = s.hold.view(&room, &sending, now);
    s.in_call = !seen.is_empty();
    // The end of the membership itself is hours away.
    s.ask_again = ask_again.filter(|at| *at <= s.now + LONGEST);
    s.was_held |= s.in_call && !s.joined;
}

fn leaves_room(s: &mut State) {
    s.joined = false;
    s.missing_since = Some(s.now);
}

impl Model for TwoPeople {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            hold: Hold::default(),
            joined: true,
            media: true,
            hung_up: false,
            ask_again: None,
            now: Duration::ZERO,
            missing_since: None,
            lapses: 0,
            steps: 0,
            in_call: false,
            was_held: false,
        };
        look(&mut state);
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !s.hung_up {
            actions.push(Action::HangUp);
            if s.joined && s.lapses < LAPSES {
                actions.push(Action::Lapse);
            }
            if !s.joined {
                actions.push(Action::Return);
            }
        } else {
            if s.joined {
                actions.push(Action::MembershipGone);
            }
            if s.media {
                actions.push(Action::MediaGone);
            }
        }
        if s.steps < STEPS {
            actions.push(Action::Clock);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::MembershipGone | Action::MediaGone)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Lapse => {
                s.lapses += 1;
                leaves_room(s);
            }
            Action::Return => {
                s.joined = true;
                s.missing_since = None;
            }
            Action::HangUp => {
                s.hung_up = true;
                return;
            }
            Action::MembershipGone => leaves_room(s),
            Action::MediaGone => s.media = false,
            Action::Clock => {
                s.steps += 1;
                s.now += STEP;
                // The room says nothing; only a hold that ends makes the call look.
                if s.ask_again.is_none_or(|at| s.now < at) {
                    return;
                }
            }
        }
        look(s);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "somebody whose media arrives stays in the call when the membership lapses",
                "□ (media ∧ missing < 30 s ⇒ in_call)",
                |_, s: &State| {
                    let missing = s
                        .missing_since
                        .is_some_and(|since| s.now - since >= LONGEST);
                    !s.media || missing || s.in_call
                },
            ),
            Rule::always(
                "nobody without a membership is held for longer than 30 s",
                "□ (missing ≥ 30 s ⇒ ¬in_call)",
                |_, s: &State| {
                    !s.in_call || s.missing_since.is_none_or(|since| s.now - since < LONGEST)
                },
            ),
            Rule::settled(
                "whoever hung up is gone from the call",
                "◇□ (hung_up ⇒ ¬in_call)",
                |_, s: &State| !s.hung_up || !s.in_call,
            ),
            Rule::possible("a lapse is bridged", "∃◇ held", |_, s: &State| {
                s.was_held
            }),
        ]
    }
}

#[test]
fn a_one_to_one_call_outlasts_a_membership_that_lapses() {
    check(&TwoPeople);
}
