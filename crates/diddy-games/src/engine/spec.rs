//! Real engines and wire messages. Two hosts race in front of a spectator,
//! or a player acts twice (the same letter) while cards travel, or a close
//! or departure overtakes an update. One arbitrary letter may be lost, or refused by the
//! sender's plugin host, which tells the engine.
//! After the network recovers, ticks and their traffic eventually get through.

use diddy_spec::{Model, Rule, check};
use serde_json::json;
use std::fmt;

use super::tests::{counter, device, others};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    Race,
    Play,
    Close,
    GuestLeaves,
    HostLeaves,
    /// The host's plugin is gone, but not their device, so nobody is told.
    HostCrashes,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Deliver(usize),
    Lose(usize),
    Refuse(usize),
    Leave(usize),
    Recover,
}

struct Letter {
    from: usize,
    to: usize,
    content: String,
    secret: bool,
}

struct Call {
    scenario: Scenario,
    trace: Vec<Step>,
    clients: Vec<Engine>,
    budgets: Vec<Budget>,
    letters: Vec<Letter>,
    lost: bool,
    departed: Option<usize>,
    recovered: bool,
    encrypted: bool,
    addressed: bool,
}

// A live Game need not implement Clone or Debug. The trace uniquely
// determines the state and can recreate it without ever printing a hand.
impl Clone for Call {
    fn clone(&self) -> Self {
        let mut call = self.scenario.start();
        for step in &self.trace {
            self.scenario.apply(&mut call, step);
        }
        call
    }
}
impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Call")
            .field(&self.scenario)
            .field(&self.trace)
            .finish()
    }
}

impl Call {
    fn present(&self) -> impl Iterator<Item = &Engine> {
        self.clients
            .iter()
            .enumerate()
            .filter(|(i, _)| self.departed != Some(*i))
            .map(|(_, e)| e)
    }

    fn send(&mut self, from: usize, send: Send) {
        let (content, to, encrypted) = match send {
            Send::Ordinary { content, to } => (content, to, false),
            Send::Encrypted { content, to } => (content, vec![to], true),
        };
        let message = Message::parse("!r:x", &content).expect("our wire format");
        if content.contains("secret") {
            self.encrypted &= encrypted;
            self.addressed &= match message {
                Message::Hand { player, view, .. } => {
                    player == PlayerId(2) && view["secret"] == 2 && to == [device(1)]
                }
                _ => false,
            };
        }
        for d in to {
            let to = (0..self.clients.len())
                .find(|&i| device(i) == d)
                .expect("call device");
            self.letters.push(Letter {
                from,
                to,
                content: content.clone(),
                secret: encrypted,
            });
        }
    }

    fn flush(&mut self, i: usize, now: u64) {
        for send in self.clients[i].flush(now, &mut self.budgets[i]) {
            self.send(i, send);
        }
    }

    fn command(&mut self, i: usize, now: u64, command: Command) {
        let mut pick = |_| 0;
        if let Some(send) = self.clients[i].command(
            command,
            &mut Ctx {
                now,
                pick: &mut pick,
            },
            &mut self.budgets[i],
        ) {
            self.send(i, send);
        }
        self.flush(i, now);
    }

    fn deliver(&mut self, i: usize, now: u64) {
        let Letter {
            from, to, content, ..
        } = self.letters.remove(i);
        if self.departed == Some(to) {
            return;
        }
        self.clients[to].receive(
            &device(from).user_id,
            &content,
            &mut Ctx {
                now,
                pick: &mut |_| 0,
            },
        );
        self.flush(to, now);
    }

    fn drain(&mut self, now: u64) {
        for _ in 0..32 {
            if self.letters.is_empty() {
                return;
            }
            self.deliver(0, now);
        }
        panic!("messages caused an endless exchange");
    }
}

impl Model for Scenario {
    type Action = Step;
    type State = Call;

    fn start(&self) -> Call {
        let n = if *self == Self::Race { 3 } else { 2 };
        let devices: Vec<_> = (0..n).map(device).collect();
        let clients = (0..n)
            .map(|i| {
                let mut e = Engine::new("!r:x".into(), device(i), devices.clone(), counter);
                e.set_encrypted(others(devices.clone(), i));
                e
            })
            .collect();
        let mut c = Call {
            scenario: *self,
            trace: vec![],
            clients,
            budgets: (0..n).map(|_| Budget::default()).collect(),
            letters: vec![],
            lost: false,
            departed: None,
            recovered: false,
            encrypted: true,
            addressed: true,
        };
        let open = || Command::Open {
            kind: GameKind::Poker,
            options: json!({}),
        };
        c.command(0, 100, open());
        if *self == Self::Race {
            c.command(1, 100, open());
            return c;
        }
        c.drain(100);
        c.command(1, 110, Command::Join {});
        c.drain(110);
        c.command(0, 1100, Command::Start {});
        if *self == Self::Play {
            // The public state arrived, the first hand is still under way.
            c.deliver(0, 1100);
            c.command(1, 1200, Command::Act { action: json!({}) });
            let last = c.letters.last().expect("action");
            c.letters.push(Letter {
                from: last.from,
                to: last.to,
                content: last.content.clone(),
                secret: last.secret,
            });
        }
        if *self == Self::Close {
            c.command(0, 2100, Command::Close {});
        }
        c
    }

    fn actions(&self, s: &Call) -> Vec<Step> {
        if s.recovered {
            return vec![];
        }
        let mut steps = vec![];
        for i in 0..s.letters.len() {
            steps.push(Step::Deliver(i));
            if !s.lost {
                steps.push(Step::Lose(i));
                steps.push(Step::Refuse(i));
            }
        }
        if s.departed.is_none() {
            match self {
                Self::HostLeaves | Self::HostCrashes => steps.push(Step::Leave(0)),
                Self::GuestLeaves => steps.push(Step::Leave(1)),
                _ => {}
            }
        }
        if steps.is_empty() {
            steps.push(Step::Recover);
        }
        steps
    }
    fn must_happen(&self, _: &Step) -> bool {
        true
    }

    fn apply(&self, c: &mut Call, a: &Step) {
        c.trace.push(*a);
        match *a {
            Step::Deliver(i) => c.deliver(i, 2200),
            Step::Lose(i) => {
                c.letters.remove(i);
                c.lost = true;
            }
            Step::Refuse(i) => {
                let Letter {
                    from,
                    to,
                    content,
                    secret,
                } = c.letters.remove(i);
                let to = device(to);
                let send = if secret {
                    Send::Encrypted { content, to }
                } else {
                    Send::Ordinary {
                        content,
                        to: vec![to],
                    }
                };
                c.clients[from].unsent(&send, 2200);
                c.lost = true;
            }
            Step::Leave(i) => {
                c.departed = Some(i);
                if *self == Self::HostCrashes {
                    return;
                }
                let other = 1 - i;
                c.clients[other].participants(
                    vec![device(other)],
                    &mut Ctx {
                        now: 2200,
                        pick: &mut |_| 0,
                    },
                );
                c.flush(other, 2200);
            }
            Step::Recover => {
                // Long enough to miss the statements of a host who is still there. Whoever
                // left the call must be noticed without that.
                let now = if *self == Self::HostCrashes {
                    60_000
                } else {
                    20_000
                };
                for i in 0..c.clients.len() {
                    if c.departed != Some(i) {
                        c.flush(i, now);
                    }
                }
                c.drain(now);
                c.recovered = true;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        let mut rules = vec![
            Rule::settled(
                "one table after delivery",
                "◇□ ∀ i,j ∈ call: table_i = table_j",
                |_, s: &Call| {
                    let mut views = s.present().map(Engine::state);
                    let first = views.next().flatten();
                    first.is_some() && views.all(|v| v == first)
                },
            ),
            Rule::always(
                "private views only encrypted",
                "□ ∀ m: secret(m) ⇒ encrypted(m)",
                |_, s: &Call| s.encrypted,
            ),
            Rule::always(
                "only the owner's device receives a hand",
                "□ ∀ m: secret(m) ⇒ to(m) = {owner(m)}",
                |_, s: &Call| s.addressed,
            ),
            Rule::always(
                "one action counts at most once",
                "□ ∀ i: count_i ≤ 1",
                |_, s: &Call| {
                    s.present().all(|e| {
                        e.state()
                            .is_none_or(|t| t.public.as_u64().unwrap_or_default() <= 1)
                    })
                },
            ),
            Rule::always(
                "the hand belongs to this round",
                "□ ∀ i: hand_i ≠ ∅ ⇒ round(hand_i) = public_i",
                |_, s: &Call| {
                    s.present().all(|e| {
                        e.private()
                            .is_none_or(|v| e.state().is_some_and(|t| v["round"] == t.public))
                    })
                },
            ),
            Rule::step(
                "a refused hand is still owed",
                "□ refused(hand_p, r) ⇒ sent′_p ≠ r",
                |_, s: &Call, step: &Step, next: &Call| {
                    let Step::Refuse(i) = *step else {
                        return true;
                    };
                    let letter = &s.letters[i];
                    match Message::parse("!r:x", &letter.content) {
                        Some(Message::Hand { player, seq, .. }) => {
                            next.clients[letter.from].delivery.sent_hands.get(&player) != Some(&seq)
                        }
                        _ => true,
                    }
                },
            ),
            Rule::step(
                "a closed table stays closed",
                "□ ∀ i: closed_i ⇒ closed′_i",
                |_, s: &Call, _, next: &Call| {
                    s.clients.iter().zip(&next.clients).all(|(a, b)| {
                        a.state()
                            .is_none_or(|v| v.phase != Phase::Closed || b.state() == Some(v))
                    })
                },
            ),
        ];
        match self {
            Self::Race => rules.push(Rule::possible(
                "competing hosts",
                "∃◇ #hosts = 2",
                |_, s: &Call| s.present().filter(|e| e.hosting()).count() == 2,
            )),
            Self::Play => {
                rules.push(Rule::settled(
                    "lost hands heal",
                    "◇□ ∀ i: hand_i ≠ ∅",
                    |_, s: &Call| s.present().all(|e| e.private().is_some()),
                ));
                rules.push(Rule::possible(
                    "an action arrives",
                    "∃◇ count = 1",
                    |_, s: &Call| s.clients[0].state().is_some_and(|t| t.public == 1),
                ));
            }
            Self::GuestLeaves => rules.push(Rule::settled(
                "departed players lose their seats",
                "◇□ players = {host}",
                |_, s: &Call| {
                    s.clients[0]
                        .state()
                        .is_some_and(|t| t.players.len() == 1 && t.seat(&device(0)).is_some())
                },
            )),
            Self::HostLeaves | Self::HostCrashes | Self::Close => rules.push(Rule::settled(
                "no game without a host",
                "◇□ ∀ i ∈ call: closed_i",
                |_, s: &Call| {
                    s.present()
                        .all(|e| e.state().is_some_and(|t| t.phase == Phase::Closed))
                },
            )),
        }
        rules
    }
}

#[test]
fn simultaneous_tables() {
    check(&Scenario::Race);
}
#[test]
fn a_double_action_and_two_hands() {
    check(&Scenario::Play);
}
#[test]
fn closing_and_leaving() {
    for scenario in [
        Scenario::Close,
        Scenario::GuestLeaves,
        Scenario::HostLeaves,
        Scenario::HostCrashes,
    ] {
        check(&scenario);
    }
}
