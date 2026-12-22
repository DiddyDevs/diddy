//! A table of two while bets and words are under way, the clock runs out and players go and come
//! back, in every order. A message is made for the round its player sees and may arrive when
//! that round is long over.

use std::collections::BTreeMap;

use diddy_spec::{Model, Rule, check};
use serde_json::{Value, json};

use super::table::Seat;
use super::*;

const PLAYERS: [PlayerId; 2] = [PlayerId(0), PlayerId(1)];
/// One bet leaves less than the smallest chip, so that losing it means buying again.
const STACK: u64 = 15;
const CHIP: u64 = 10;

struct Room {
    rounds: u64,
    /// How many messages the players send; the clock does the rest.
    moves: u8,
}

#[derive(Clone, Debug)]
struct State {
    game: Roulette,
    now: u64,
    /// The message on its way to the host: who sent it, for which round, and what.
    sent: Option<(PlayerId, u64, &'static str)>,
    moves: u8,
    /// Who left; once is enough.
    gone: Option<PlayerId>,
    /// Somebody bought chips, and somebody left while the wheel turned: to see that the search
    /// gets there.
    bought: bool,
    left_in_spin: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Send(PlayerId, &'static str),
    Arrive,
    /// The clock of the host fires before anything is due.
    Tick,
    TimeIsUp,
    Leave(PlayerId),
    ComeBack,
}

/// Red wins the first round, zero the second.
fn with_ctx<T>(now: u64, round: u64, run: impl FnOnce(&mut Ctx<'_>) -> T) -> T {
    let mut pick = |n: usize| usize::from(round == 1) % n;
    run(&mut Ctx {
        now,
        pick: &mut pick,
    })
}

fn table(s: &State) -> &Table {
    &s.game.0
}

fn message(round: u64, kind: &str) -> Value {
    match kind {
        "red" | "black" => {
            json!({ "do": "bet", "round": round, "kind": kind, "amount": CHIP })
        }
        kind => json!({ "do": kind, "round": round }),
    }
}

fn bets(seat: &Seat) -> Vec<(Spot, Chips)> {
    seat.bets.iter().map(|bet| (bet.spot, bet.amount)).collect()
}

/// What each player owns, on the layout or not, whoever left included.
fn worth(table: &Table) -> BTreeMap<PlayerId, u64> {
    let in_play = table.phase != Phase::Result;
    let kept = table
        .balances
        .iter()
        .map(|(&player, chips)| (player, chips.0));
    let seated = table.seats.iter().map(|seat| {
        let staked = if in_play { seat.staked().0 } else { 0 };
        (seat.player, seat.stack.0 + staked)
    });
    kept.chain(seated).collect()
}

/// What the step may do to what each player owns.
fn expected(s: &State, action: &Action, after: &State) -> BTreeMap<PlayerId, u64> {
    let (before, now) = (table(s), table(after));
    let mut expected = worth(before);
    if before.phase == Phase::Spinning && now.phase == Phase::Result {
        let number = now.number.unwrap_or(u8::MAX);
        for seat in &before.seats {
            let back: u64 = seat
                .bets
                .iter()
                .filter(|bet| bet.spot.wins(number))
                .map(|bet| bet.amount.0 * (bet.spot.kind.pays() + 1))
                .sum();
            expected.insert(seat.player, seat.stack.0 + back);
        }
    }
    match *action {
        Action::Arrive => {
            if let Some((player, _, "rebuy")) = s.sent
                && format!("{:?}", s.game) != format!("{:?}", after.game)
            {
                expected.insert(player, STACK);
            }
        }
        // Chips on the layout stay with the bank once the wheel turns.
        Action::Leave(player) if before.phase == Phase::Spinning => {
            if let Some(seat) = before.seat_of(player) {
                expected.insert(player, before.seats[seat].stack.0);
            }
        }
        _ => {}
    }
    expected
}

impl Model for Room {
    type State = State;
    type Action = Action;
    const MAX_STATES: usize = 200_000;

    fn start(&self) -> State {
        let options = Options {
            stack: STACK,
            min_chip: CHIP,
            max_bet: 2 * CHIP,
            bet_seconds: 30,
        };
        State {
            game: Roulette(Table::new(options, &PLAYERS, 0)),
            now: 0,
            sent: None,
            moves: 0,
            gone: None,
            bought: false,
            left_in_spin: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let table = table(s);
        let mut actions = vec![Action::Tick];
        if table.round <= self.rounds || table.phase != Phase::Betting {
            actions.push(Action::TimeIsUp);
        }
        if s.sent.is_some() {
            actions.push(Action::Arrive);
        } else if s.moves < self.moves {
            for seat in &table.seats {
                let mut kinds = vec!["ready"];
                if seat.bets.is_empty() {
                    kinds.extend(["red", "black"]);
                } else {
                    kinds.push("clear");
                }
                if seat.stack.0 < CHIP {
                    kinds.push("rebuy");
                }
                let player = seat.player;
                actions.extend(kinds.into_iter().map(|kind| Action::Send(player, kind)));
            }
        }
        match s.gone {
            None => actions.extend(PLAYERS.map(Action::Leave)),
            Some(player) if table.seat_of(player).is_none() => actions.push(Action::ComeBack),
            Some(_) => {}
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Arrive | Action::TimeIsUp)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let (now, round) = (s.now, table(s).round);
        match *action {
            Action::Send(player, kind) => {
                s.sent = Some((player, round, kind));
                s.moves += 1;
            }
            Action::Arrive => {
                let (player, of, kind) = s.sent.take().expect("under way");
                // Refused or not: the rules say what must hold either way.
                let done = with_ctx(now, round, |ctx| {
                    s.game.act(player, &message(of, kind), ctx)
                });
                s.bought |= kind == "rebuy" && done.is_ok();
            }
            Action::Tick => {
                with_ctx(now, round, |ctx| s.game.tick(ctx));
            }
            Action::TimeIsUp => {
                s.now = now.max(table(s).deadline);
                with_ctx(s.now, round, |ctx| s.game.tick(ctx));
            }
            Action::Leave(player) => {
                s.gone = Some(player);
                s.left_in_spin |= table(s).phase == Phase::Spinning;
                with_ctx(now, round, |ctx| s.game.leave(player, ctx));
            }
            Action::ComeBack => {
                let player = s.gone.expect("gone");
                let _ = with_ctx(now, round, |ctx| s.game.join(player, ctx));
            }
        }
    }

    /// `T` is the table, `t` the time and `m` a message.
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "chips move only as the payouts say",
                "□ worth′(p) = worth(p), but stack(p) + Σ winning (pays + 1)·bet when the wheel stops, a new stack, and − bets(p) if p leaves the turning wheel",
                |_, s: &State, action: &Action, after: &State| {
                    worth(table(after)) == expected(s, action, after)
                },
            ),
            Rule::step(
                "a message for another round does nothing",
                "□ (arrives(m) ∧ m.round ≠ round ⇒ T′ = T)",
                |_, s: &State, action: &Action, after: &State| {
                    *action != Action::Arrive
                        || s.sent.is_none_or(|(_, round, _)| round == table(s).round)
                        || format!("{:?}", s.game) == format!("{:?}", after.game)
                },
            ),
            Rule::step(
                "nothing is bet or taken back once betting is closed",
                "□ (phase ≠ betting ∧ round′ = round ⇒ bets′(p) = bets(p))",
                |_, s: &State, _, after: &State| {
                    let (before, after) = (table(s), table(after));
                    before.phase == Phase::Betting
                        || after.round != before.round
                        || before.seats.iter().all(|seat| {
                            after
                                .seat_of(seat.player)
                                .is_none_or(|i| bets(&after.seats[i]) == bets(seat))
                        })
                },
            ),
            Rule::step(
                "the clock acts only when the time is up",
                "□ (tick ∧ t < deadline ⇒ T′ = T)",
                |_, s: &State, action: &Action, after: &State| {
                    *action != Action::Tick
                        || s.now >= table(s).deadline
                        || format!("{:?}", s.game) == format!("{:?}", after.game)
                },
            ),
            Rule::always(
                "no number is known while bets are taken",
                "□ (phase = betting ⇔ public.number = null)",
                |_, s: &State| {
                    let public = s.game.public();
                    (table(s).phase == Phase::Betting) == public["number"].is_null()
                },
            ),
            Rule::step(
                "the number stays until the next betting",
                "□ (number ≠ ∅ ∧ round′ = round ⇒ number′ = number)",
                |_, s: &State, _, after: &State| {
                    let (before, after) = (table(s), table(after));
                    before.number.is_none()
                        || after.round != before.round
                        || after.number == before.number
                },
            ),
            Rule::always(
                "nobody waits when all are ready",
                "□ (phase = betting ⇒ ¬(∀ p: ready(p) ∧ ∃ p: bets(p) ≠ ∅))",
                |_, s: &State| {
                    let table = table(s);
                    table.phase != Phase::Betting
                        || !table.seats.iter().all(|seat| seat.ready)
                        || table.seats.iter().all(|seat| seat.bets.is_empty())
                },
            ),
            Rule::step(
                "the wheel spins only for chips",
                "□ (betting ∧ spinning′ ⇒ ∃ p: bets′(p) ≠ ∅)",
                |_, s: &State, _, after: &State| {
                    let (before, after) = (table(s), table(after));
                    before.phase != Phase::Betting
                        || after.phase != Phase::Spinning
                        || after.seats.iter().any(|seat| !seat.bets.is_empty())
                },
            ),
            Rule::settled(
                "every spin is paid and the next betting opens",
                "◇□ phase = betting",
                |_, s: &State| table(s).phase == Phase::Betting,
            ),
            Rule::possible(
                "a message arrives late",
                "∃◇ m under way ∧ m.round < round",
                |_, s: &State| s.sent.is_some_and(|(_, round, _)| round < table(s).round),
            ),
            Rule::possible(
                "somebody wins",
                "∃◇ ∃ p: won(p) > 0",
                |_, s: &State| table(s).winnings.iter().any(|w| w.won > Chips::ZERO),
            ),
            Rule::possible(
                "somebody buys chips again",
                "∃◇ rebuy(p)",
                |_, s: &State| s.bought,
            ),
            Rule::possible(
                "somebody leaves during a spin",
                "∃◇ (spinning ∧ leaves(p))",
                |_, s: &State| s.left_in_spin,
            ),
        ]
    }
}

#[test]
fn messages_clock_and_players_in_every_order() {
    check(&Room {
        rounds: 2,
        moves: 3,
    });
}
