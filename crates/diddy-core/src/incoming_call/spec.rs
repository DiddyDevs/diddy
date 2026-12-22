//! When a call may ring, in every order in which invitations, their withdrawals, declines on our
//! other device, clicks and timers can come.
//!
//! Bob calls us up to twice, a minute apart. A room's events arrive in the order they were sent,
//! but one whose key is late is read later than those after it (`retry_undecrypted_event`), so
//! the specs with `late_keys` let every event overtake every other.

use diddy_spec::{Model, Rule, check};

use super::*;

const BOB: &str = "@bob:example.org";
const ROOM: &str = "!room:example.org";
const CALLS: usize = 2;

struct Ringing {
    /// Each call is announced in both shapes of invitation.
    both_shapes: bool,
    late_keys: bool,
    rules: fn() -> Vec<Rule<Ringing>>,
}

/// What travels to this device. The number is the call it is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Invite(usize),
    /// The same call in the other shape, a moment later.
    Notification(usize),
    /// Bob hung up.
    Withdrawal(usize),
    /// Our phone declined it.
    Decline(usize),
}

#[derive(Clone, Copy, Debug)]
enum Action {
    BobCalls,
    BobHangsUp,
    PhoneDeclines,
    /// Decline, dismiss or answer: they end the offer here in the same way.
    WeEndIt,
    /// The lifetime of this call's invitations is over.
    Lapses(usize),
    /// By its place among the events under way.
    Arrives(usize),
}

#[derive(Clone, Debug, Default)]
struct State {
    calls: PendingCalls,
    under_way: Vec<Event>,
    placed: usize,
    hung_up: [bool; CALLS],
    declined: [bool; CALLS],
    lapsed: [bool; CALLS],
    /// This device has learned that the call is over.
    over: [bool; CALLS],
    /// How often the call started to ring.
    rang: [u8; CALLS],
}

fn id(event: Event) -> String {
    format!("${event:?}")
}

fn call_of(pending: &Pending) -> usize {
    usize::from(pending.sent_at_ms >= 60_000)
}

impl State {
    fn ringing(&self) -> Option<usize> {
        self.calls.get(ROOM).map(call_of)
    }

    fn invited(&mut self, event: Event, call: usize, moment: u64) {
        // `live_invite_for_us` drops what has lapsed.
        if self.lapsed[call] {
            return;
        }
        let offered = self.calls.offer(
            ROOM,
            Pending {
                event_id: id(event),
                sent_at_ms: 60_000 * call as u64 + moment,
                also: Vec::new(),
                caller_id: BOB.into(),
                kind: IncomingCallKind::Ring,
                legacy_format: false,
                others_seen: false,
            },
        );
        self.rang[call] += u8::from(offered);
    }
}

impl Model for Ringing {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        let last = s.placed.checked_sub(1);
        if s.placed < CALLS && last.is_none_or(|call| s.hung_up[call] || s.lapsed[call]) {
            actions.push(Action::BobCalls);
        }
        if let Some(call) = last {
            if !s.hung_up[call] && !s.lapsed[call] {
                actions.push(Action::BobHangsUp);
            }
            if !s.declined[call] && !s.lapsed[call] {
                actions.push(Action::PhoneDeclines);
            }
        }
        if s.ringing().is_some() {
            actions.push(Action::WeEndIt);
        }
        actions.extend(
            (0..s.placed)
                .filter(|&call| !s.lapsed[call])
                .map(Action::Lapses),
        );
        let readable = if self.late_keys {
            s.under_way.len()
        } else {
            s.under_way.len().min(1)
        };
        actions.extend((0..readable).map(Action::Arrives));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Lapses(_) | Action::Arrives(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let last = s.placed.saturating_sub(1);
        match *action {
            Action::BobCalls => {
                s.under_way.push(Event::Invite(s.placed));
                if self.both_shapes {
                    s.under_way.push(Event::Notification(s.placed));
                }
                s.placed += 1;
            }
            Action::BobHangsUp => {
                s.hung_up[last] = true;
                s.under_way.push(Event::Withdrawal(last));
            }
            Action::PhoneDeclines => {
                s.declined[last] = true;
                s.under_way.push(Event::Decline(last));
            }
            Action::WeEndIt => {
                let ended = s.calls.end(ROOM, None).expect("it rings");
                s.over[call_of(&ended)] = true;
            }
            Action::Lapses(call) => {
                // The timer of the offer names its event.
                for event in [Event::Invite(call), Event::Notification(call)] {
                    s.calls.end(ROOM, Some(&id(event)));
                }
                s.lapsed[call] = true;
                s.over[call] = true;
            }
            Action::Arrives(index) => match s.under_way.remove(index) {
                event @ Event::Invite(call) => s.invited(event, call, 0),
                event @ Event::Notification(call) => s.invited(event, call, 400),
                Event::Withdrawal(call) => {
                    s.calls.withdrawn(ROOM, BOB);
                    // What he called before that is over as well.
                    s.over[..=call].fill(true);
                }
                Event::Decline(call) => {
                    // The phone answers every invitation it knows of.
                    s.calls.declined_elsewhere(ROOM, &id(Event::Invite(call)));
                    if self.both_shapes {
                        s.calls
                            .declined_elsewhere(ROOM, &id(Event::Notification(call)));
                    }
                    s.over[call] = true;
                }
            },
        }
        if !self.late_keys {
            return;
        }
        // In any order: how they lie there means nothing.
        s.under_way.sort_by_key(|event| format!("{event:?}"));
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        (self.rules)()
    }

    fn describe(&self, s: &State, action: &Action) -> String {
        match *action {
            Action::Arrives(index) => format!("Arrives: {:?}", s.under_way[index]),
            action => format!("{action:?}"),
        }
    }

    fn show(&self, s: &State) -> String {
        format!(
            "ringing: {:?}, rang: {:?}, over: {:?}",
            s.ringing(),
            s.rang,
            s.over
        )
    }
}

/// `k` is a call, `ringing` the call that rings or `∅`. `over_k` holds from the moment this
/// device learns, in whatever way, that `k` has ended.
fn rings_once() -> Rule<Ringing> {
    Rule::always(
        "a call rings once",
        "□ ∀ k: rang_k ≤ 1",
        |_, s: &State| s.rang.iter().all(|&rang| rang <= 1),
    )
}

fn over_is_over() -> Rule<Ringing> {
    Rule::always(
        "a call that is over does not ring",
        "□ ∀ k: over_k ⇒ ringing ≠ k",
        |_, s: &State| s.ringing().is_none_or(|call| !s.over[call]),
    )
}

fn rings_until_over() -> Rule<Ringing> {
    Rule::step(
        "a call rings until it is over or a newer one comes",
        "□ (ringing = k ∧ ringing′ ≠ k ⇒ over′_k ∨ ringing′ > k)",
        |_, before: &State, _, after: &State| {
            before.ringing().is_none_or(|call| {
                after.ringing() == Some(call) || after.over[call] || after.ringing() > Some(call)
            })
        },
    )
}

fn rings_at_all() -> Rule<Ringing> {
    Rule::step(
        "an invitation rings unless its call is over",
        "□ (a = invite(k) ∧ ¬over_k ∧ rang_k = 0 ∧ ¬(ringing > k) ⇒ ringing′ = k)",
        |_, before: &State, action, after: &State| {
            let Action::Arrives(index) = *action else {
                return true;
            };
            let (Event::Invite(call) | Event::Notification(call)) = before.under_way[index] else {
                return true;
            };
            before.over[call]
                || before.rang[call] > 0
                || before.ringing() > Some(call)
                || after.ringing() == Some(call)
        },
    )
}

fn falls_silent() -> Rule<Ringing> {
    Rule::settled(
        "it falls silent by itself",
        "◇□ ringing = ∅",
        |_, s: &State| s.ringing().is_none(),
    )
}

fn both_can_ring() -> Rule<Ringing> {
    Rule::possible(
        "both calls can ring",
        "∃◇ ∀ k: rang_k ≥ 1",
        |_, s: &State| s.rang.iter().all(|&rang| rang >= 1),
    )
}

#[test]
fn events_in_the_order_they_were_sent() {
    check(&Ringing {
        both_shapes: false,
        late_keys: false,
        rules: || {
            vec![
                rings_once(),
                over_is_over(),
                rings_until_over(),
                rings_at_all(),
                falls_silent(),
                both_can_ring(),
            ]
        },
    });
}

#[test]
fn a_call_announced_in_both_shapes() {
    check(&Ringing {
        both_shapes: true,
        late_keys: false,
        rules: || {
            vec![
                rings_once().known_gap("its second invitation rings again"),
                over_is_over().known_gap("its second invitation rings again"),
                rings_until_over(),
                rings_at_all(),
                falls_silent(),
                both_can_ring(),
            ]
        },
    });
}

#[test]
fn events_whose_keys_come_late() {
    check(&Ringing {
        both_shapes: false,
        late_keys: true,
        rules: || {
            vec![
                rings_once(),
                over_is_over().known_gap("an invitation read after its withdrawal rings"),
                rings_until_over().known_gap("an older invitation replaces a newer one"),
                rings_at_all(),
                falls_silent(),
                both_can_ring(),
            ]
        },
    });
}
