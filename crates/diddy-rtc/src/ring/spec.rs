//! A call that we start, while the other one arrives, leaves or declines, the server answers our
//! notification, the ring times out and we hang up, in every order.

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::members::Format;
use crate::port::Origin;

const ME: &str = "@me:example.org";
const BOB: &str = "@bob:example.org";
/// How often somebody appears in the member list or goes from it.
const CHANGES: u8 = 3;

struct Call {
    kind: CallKind,
}

#[derive(Clone, Debug)]
struct State {
    ring: Ring,
    now: Duration,
    other: bool,
    /// Another device of ours.
    ours: bool,
    changes: u8,
    joined: bool,
    /// Somebody else was there when our membership was accepted, or before.
    busy_at_join: bool,
    came: bool,
    left: bool,
    declined: bool,
    notifications: u8,
    /// The answer to the notification: whether it got through.
    answer: Option<bool>,
    withdrawals: u8,
    timed_out: bool,
    /// A withdrawal went out although somebody had come, or before the notification was in.
    bad_withdrawal: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Accepted,
    Other,
    OwnDevice,
    Decline,
    Answer(bool),
    Timeout,
    Leave,
}

fn member(user: &str) -> Member {
    Member {
        id: user.into(),
        user_id: user.into(),
        device_id: Some("D".into()),
        format: Format::Sticky,
        event_id: "$m".into(),
        slot_id: names::ROOM_SLOT.into(),
        joined_at_ms: 0,
        expires_at_ms: None,
        transports: Vec::new(),
        intent: None,
        key_type: names::KEY,
    }
}

fn tell_members(s: &mut State) {
    let mut present = vec![member(ME)];
    if s.ours {
        present.push(member(ME));
    }
    if s.other {
        present.push(member(BOB));
    }
    s.ring.members(&present);
}

/// What a driver does after every input: sends what there is to send.
fn send(s: &mut State) {
    while let Some(out) = s.ring.take_send() {
        match out {
            RingSend::Notification(_) => s.notifications += 1,
            RingSend::Withdrawal(_) => {
                s.withdrawals += 1;
                s.bad_withdrawal |= s.came || s.answer != Some(true);
            }
        }
    }
}

impl Model for Call {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            ring: Ring::new(
                self.kind,
                true,
                None,
                names::ROOM_SLOT.into(),
                ME.into(),
                None,
            ),
            now: Duration::ZERO,
            other: false,
            ours: false,
            changes: 0,
            joined: false,
            busy_at_join: false,
            came: false,
            left: false,
            declined: false,
            notifications: 0,
            answer: None,
            withdrawals: 0,
            timed_out: false,
            bad_withdrawal: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !s.joined && !s.left {
            actions.push(Action::Accepted);
        }
        if s.changes < CHANGES {
            actions.extend([Action::Other, Action::OwnDevice]);
        }
        if s.notifications > 0 && !s.declined {
            actions.push(Action::Decline);
        }
        if s.ring.in_flight() {
            actions.extend([Action::Answer(true), Action::Answer(false)]);
        }
        if s.ring.next_change().is_some() {
            actions.push(Action::Timeout);
        }
        if !s.left {
            actions.push(Action::Leave);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(_) | Action::Timeout)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Accepted => {
                s.joined = true;
                s.busy_at_join = s.came;
                let now = Now {
                    running: s.now,
                    wall_ms: 0,
                };
                s.ring.joined("$member", now);
                send(s);
                // A refresh later on is accepted as well.
                s.ring.joined("$refresh", now);
            }
            Action::Other => {
                s.changes += 1;
                s.other = !s.other;
                s.came |= s.other && !s.left;
                tell_members(s);
            }
            Action::OwnDevice => {
                s.changes += 1;
                s.ours = !s.ours;
                tell_members(s);
            }
            Action::Decline => {
                s.declined = true;
                let out = decline_event("$ring");
                s.ring.declined(&RoomEvent {
                    event_id: "$decline".into(),
                    sender: BOB.into(),
                    event_type: out.event_type,
                    state_key: None,
                    origin_server_ts: 0,
                    content: out.content,
                    origin: Origin::Cleartext,
                });
            }
            Action::Answer(through) => {
                s.answer = Some(through);
                if through {
                    s.ring.sent("$ring");
                } else {
                    s.ring.not_sent();
                }
            }
            Action::Timeout => {
                s.now = s.ring.next_change().unwrap_or(s.now);
                s.timed_out = true;
                s.ring.time(Now {
                    running: s.now,
                    wall_ms: 0,
                });
            }
            Action::Leave => {
                s.left = true;
                s.ring.leave();
            }
        }
        send(s);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        let mut rules = vec![
            Rule::always(
                "the room is told once",
                "□ (notifications ≤ 1)",
                |_, s: &State| s.notifications <= 1,
            ),
            Rule::always(
                "nobody is told of a call that others are in",
                "□ (somebody there at our join ⇒ notifications = 0)",
                |_, s: &State| !s.busy_at_join || s.notifications == 0,
            ),
            Rule::always(
                "only an unanswered ring is withdrawn, and never ahead of it",
                "□ (withdrawal ⇒ nobody came ∧ notification in)",
                |_, s: &State| !s.bad_withdrawal && s.withdrawals <= 1,
            ),
            Rule::settled(
                "an unanswered ring is taken back",
                "◇□ (in ∧ nobody came ∧ (left ∨ timed out) ⇒ withdrawn)",
                |_, s: &State| {
                    s.answer != Some(true)
                        || s.came
                        || !(s.left || s.timed_out)
                        || s.withdrawals == 1
                },
            ),
            Rule::step(
                "over stays over",
                "□ (over ⇒ over′ = over)",
                |_, before: &State, _, after: &State| {
                    !matches!(before.ring.state(), RingState::Over(_))
                        || before.ring.state() == after.ring.state()
                },
            ),
        ];
        match self.kind {
            CallKind::Group => rules.push(Rule::always(
                "a group call never ends or rings by itself",
                "□ state = quiet",
                |_, s: &State| s.ring.state() == RingState::Quiet,
            )),
            CallKind::Direct => rules.extend([
                Rule::settled(
                    "a ring comes to an end",
                    "◇□ state ≠ ringing",
                    |_, s: &State| s.ring.state() != RingState::Ringing,
                ),
                Rule::step(
                    "whoever picked up is not reported as unanswered or declined",
                    "□ (came ⇒ ¬new(Declined) ∧ ¬new(RingNotSent) ∧ ¬new(Unanswered))",
                    |_, before: &State, _, after: &State| {
                        !after.came
                            || before.ring.state() == after.ring.state()
                            || !matches!(
                                after.ring.state(),
                                RingState::Over(
                                    EndReason::Declined
                                        | EndReason::RingNotSent
                                        | EndReason::Unanswered
                                )
                            )
                    },
                ),
                Rule::settled(
                    "the call ends when the other one is gone",
                    "◇□ (¬left ∧ came ∧ ¬other ⇒ over)",
                    |_, s: &State| {
                        s.left || !s.came || s.other || matches!(s.ring.state(), RingState::Over(_))
                    },
                ),
                Rule::always(
                    "a declined call ends",
                    "□ (¬left ∧ declined ∧ in ∧ nobody came ⇒ over)",
                    |_, s: &State| {
                        s.left
                            || !s.declined
                            || s.came
                            || s.answer != Some(true)
                            || matches!(s.ring.state(), RingState::Over(_))
                    },
                ),
                Rule::possible("it is declined", "∃◇ Declined", |_, s: &State| {
                    s.ring.state() == RingState::Over(EndReason::Declined)
                }),
                Rule::possible("nobody answers", "∃◇ Unanswered", |_, s: &State| {
                    s.ring.state() == RingState::Over(EndReason::Unanswered)
                }),
                Rule::possible("the ring fails", "∃◇ RingNotSent", |_, s: &State| {
                    s.ring.state() == RingState::Over(EndReason::RingNotSent)
                }),
                Rule::possible("the other one goes", "∃◇ OthersLeft", |_, s: &State| {
                    s.ring.state() == RingState::Over(EndReason::OthersLeft)
                }),
            ]),
        }
        rules
    }
}

#[test]
fn a_direct_call_that_we_start() {
    check(&Call {
        kind: CallKind::Direct,
    });
}

#[test]
fn a_group_call_that_we_start() {
    check(&Call {
        kind: CallKind::Group,
    });
}
