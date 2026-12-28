//! Our own hand while we raise and lower it, our membership is refreshed and the server answers,
//! in every order.

use std::collections::BTreeMap;

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::members::Format;
use crate::port::Origin;

const ME: &str = "@me:example.org";
const CLICKS: u8 = 4;
const REFRESHES: u8 = 2;
const FAILURES: u8 = 1;

struct OurHand;

#[derive(Clone, Debug)]
struct State {
    hands: Hands,
    /// The hands of ours that are in the room, by event id, with the membership event.
    room: BTreeMap<String, String>,
    membership: u8,
    wanted: bool,
    /// What is on its way to the server.
    sending: Option<String>,
    /// Whether it is in the room already, as the sync may tell before the answer does.
    echoed: bool,
    redacting: VecDeque<String>,
    sent: u8,
    clicks: u8,
    failures: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Click,
    Refresh,
    /// The event comes back with the sync before the answer.
    Echo,
    Accept,
    Refuse,
    Redact,
}

fn refresh(s: &mut State) {
    s.hands.members(&[Member {
        id: "me".into(),
        user_id: ME.into(),
        device_id: None,
        format: Format::State,
        event_id: format!("$member{}", s.membership),
        slot_id: names::ROOM_SLOT.into(),
        joined_at_ms: 0,
        expires_at_ms: None,
        transports: Vec::new(),
        intent: None,
        key_type: names::STATE_KEY,
    }]);
}

fn drive(s: &mut State) {
    while let Some(request) = s.hands.next_request() {
        match request {
            Request::Redact { event_id } => s.redacting.push_back(event_id),
            Request::Send(event) => {
                let on = event.content["m.relates_to"]["event_id"].as_str();
                s.sending = on.map(str::to_owned);
            }
            _ => {}
        }
    }
}

fn current(s: &State) -> String {
    format!("$member{}", s.membership)
}

impl Model for OurHand {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            hands: Hands::new("me".into(), ME.into()),
            room: BTreeMap::new(),
            membership: 0,
            wanted: false,
            sending: None,
            echoed: false,
            redacting: VecDeque::new(),
            sent: 0,
            clicks: 0,
            failures: 0,
        };
        refresh(&mut state);
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.clicks < CLICKS {
            actions.push(Action::Click);
        }
        if s.membership < REFRESHES {
            actions.push(Action::Refresh);
        }
        if s.sending.is_some() {
            actions.push(Action::Accept);
            if !s.echoed {
                actions.push(Action::Echo);
            }
            if !s.echoed && s.failures < FAILURES {
                actions.push(Action::Refuse);
            }
        }
        if !s.redacting.is_empty() {
            actions.push(Action::Redact);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Accept | Action::Refuse | Action::Redact)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Click => {
                s.clicks += 1;
                s.wanted = !s.wanted;
                s.hands.wish(s.wanted);
            }
            Action::Refresh => {
                s.membership += 1;
                refresh(s);
            }
            Action::Echo => {
                if let Some(on) = s.sending.clone() {
                    s.echoed = true;
                    let id = format!("$hand{}", s.sent);
                    let out = hand_event(&on);
                    s.room.insert(id.clone(), on);
                    s.hands.event(
                        &RoomEvent {
                            event_id: id,
                            sender: ME.into(),
                            event_type: out.event_type,
                            state_key: None,
                            origin_server_ts: u64::from(s.sent),
                            content: out.content,
                            origin: Origin::Cleartext,
                        },
                        0,
                    );
                }
            }
            Action::Accept => {
                if let Some(on) = s.sending.take() {
                    let id = format!("$hand{}", s.sent);
                    s.room.insert(id.clone(), on);
                    s.hands.sent(&id, u64::from(s.sent));
                    s.sent += 1;
                    s.echoed = false;
                }
            }
            Action::Refuse => {
                s.sending = None;
                s.failures += 1;
                s.hands.not_sent();
                // A refused hand that was never up is given up.
                s.wanted = s.hands.own.wanted;
            }
            Action::Redact => {
                if let Some(id) = s.redacting.pop_front() {
                    s.room.remove(&id);
                    s.hands.redacted(&id);
                }
            }
        }
        drive(s);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "a lowered hand leaves nothing behind",
                "◇□ (¬wanted ⇒ room = ∅)",
                |_, s: &State| s.wanted || s.room.is_empty(),
            ),
            Rule::settled(
                "a raised hand is on our current membership",
                "◇□ (wanted ∧ ¬refused ⇒ room = {current})",
                |_, s: &State| {
                    !s.wanted || s.failures > 0 || s.room.values().eq([&current(s)].into_iter())
                },
            ),
            Rule::settled(
                "there is never a second hand left",
                "◇□ |room| ≤ 1",
                |_, s: &State| s.room.len() <= 1,
            ),
            Rule::always(
                "our tile shows what we want",
                "□ (¬wanted ⇒ ¬shown)",
                |_, s: &State| s.wanted || s.hands.raised_at(ME, "me").is_none(),
            ),
            Rule::step(
                "a refresh does not drop the hand",
                "□ (shown ∧ refresh ⇒ shown′)",
                |_, before: &State, action, after: &State| {
                    !matches!(action, Action::Refresh)
                        || before.hands.raised_at(ME, "me").is_none()
                        || after.hands.raised_at(ME, "me").is_some()
                },
            ),
            Rule::possible(
                "the hand moves with us",
                "∃◇ up on $member2",
                |_, s: &State| s.room.values().any(|on| on == "$member2"),
            ),
        ]
    }
}

#[test]
fn our_hand_follows_what_we_want() {
    check(&OurHand);
}
