//! A bet or hit is on its way while another device acts, the clock runs out,
//! and either player leaves. Explore through the opening of the next round.

use super::*;
use diddy_spec::{Model, Rule, check};

struct Room;
const A: PlayerId = PlayerId(1);
const B: PlayerId = PlayerId(2);

#[derive(Clone, Debug)]
struct Snapshot {
    game: Blackjack,
    now: u64,
    sent: Option<(PlayerId, Value)>,
    sent_once: bool,
    moved: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Send,
    Arrive,
    OtherDevice,
    Tick,
    Timeout,
    Leave(PlayerId),
}

fn message(game: &Blackjack) -> Option<(PlayerId, Value)> {
    if let Some((i, _)) = game.active() {
        Some((game.seats[i].player, json!({"do":"hit","turn":game.turn})))
    } else {
        let seat = game.seats.iter().find(|s| s.state == State::Betting)?;
        Some((
            seat.player,
            json!({"do":"bet","round":game.round,"amount":10}),
        ))
    }
}

impl Model for Room {
    type State = Snapshot;
    type Action = Event;
    const MAX_STATES: usize = 10_000;

    fn start(&self) -> Snapshot {
        let ctx = &mut Ctx {
            now: 0,
            pick: &mut |_| 0,
        };
        let mut game = Blackjack::new(&Value::Null, &[A, B], ctx).expect("defaults");
        game.shoe = "3s 4s 6s 5h 6h 8d 2s 3d 4c"
            .split_whitespace()
            .map(|s| s.parse().expect("card"))
            .collect();
        game.act(A, &json!({"do":"bet","round":1,"amount":10}), ctx)
            .expect("bet");
        Snapshot {
            game,
            now: 0,
            sent: None,
            sent_once: false,
            moved: 0,
        }
    }

    fn actions(&self, s: &Snapshot) -> Vec<Event> {
        let mut events = vec![];
        if s.sent.is_some() {
            events.push(Event::Arrive);
        }
        if s.game.round == 1 {
            events.extend([Event::Tick, Event::Timeout]);
            events.extend(
                s.game
                    .seats
                    .iter()
                    .filter(|s| s.state != State::Left)
                    .map(|s| Event::Leave(s.player)),
            );
            if message(&s.game).is_some() {
                if !s.sent_once {
                    events.push(Event::Send);
                }
                if s.moved < 2 {
                    events.push(Event::OtherDevice);
                }
            }
        }
        events
    }

    fn must_happen(&self, e: &Event) -> bool {
        matches!(e, Event::Timeout | Event::Arrive)
    }

    fn apply(&self, s: &mut Snapshot, e: &Event) {
        if *e == Event::Timeout {
            s.now = s.game.deadline;
        }
        let ctx = &mut Ctx {
            now: s.now,
            pick: &mut |_| 0,
        };
        match *e {
            Event::Tick | Event::Timeout => {
                s.game.tick(ctx);
            }
            Event::Leave(p) => s.game.leave(p, ctx),
            Event::Send => {
                s.sent = message(&s.game);
                s.sent_once = true;
            }
            Event::Arrive | Event::OtherDevice => {
                let action = if *e == Event::Arrive {
                    s.sent.take()
                } else {
                    s.moved += 1;
                    message(&s.game)
                };
                if let Some((p, m)) = action {
                    let _ = s.game.act(p, &m, ctx);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a stale action changes nothing",
                "□ (arrive ∧ (wrongRound ∨ wrongTurn) ⇒ game′ = game)",
                |_, s: &Snapshot, e: &Event, next: &Snapshot| {
                    *e != Event::Arrive
                        || s.sent.as_ref().is_none_or(|(_, m)| {
                            m.get("round").is_none_or(|r| *r == s.game.round)
                                && m.get("turn").is_none_or(|t| *t == s.game.turn)
                        })
                        || s.game == next.game
                },
            ),
            Rule::step(
                "an early tick changes nothing",
                "□ (tick ∧ now < deadline ⇒ game′ = game)",
                |_, s: &Snapshot, e: &Event, next: &Snapshot| {
                    *e != Event::Tick || s.game == next.game
                },
            ),
            Rule::always(
                "play has a live hand and time left",
                "□ (playing ⇒ ∃ active hand ∧ deadline > now)",
                |_, s: &Snapshot| {
                    s.game.phase != Phase::Playing
                        || s.game.active().is_some() && s.game.deadline > s.now
                },
            ),
            Rule::step(
                "leaving returns only an undealt stake",
                "□ (leave(p) ⇒ balance′(p) = stack(p) + undealt(p))",
                |_, s: &Snapshot, e: &Event, next: &Snapshot| {
                    let Event::Leave(p) = e else {
                        return true;
                    };
                    s.game
                        .seats
                        .iter()
                        .filter(|seat| seat.player == *p)
                        .all(|seat| {
                            let refund = if s.game.phase == Phase::Betting {
                                seat.bet
                            } else {
                                Chips::ZERO
                            };
                            next.game.balances.get(p) == Some(&seat.stack.saturating_add(refund))
                        })
                },
            ),
            Rule::settled(
                "betting reopens",
                "◇□ round ≥ 2",
                |_, s: &Snapshot| s.game.round >= 2,
            ),
            Rule::possible(
                "a hit arrives in a later turn",
                "∃◇ sent.turn < turn",
                |_, s: &Snapshot| {
                    s.sent
                        .as_ref()
                        .is_some_and(|(_, m)| m["turn"].as_u64().is_some_and(|t| t < s.game.turn))
                },
            ),
        ]
    }
}

#[test]
fn actions_clock_and_leaves_in_every_order() {
    check(&Room);
}
