//! A table of three while moves are under way, the clock runs out and players go, come back and
//! buy chips, in every order. A move is made for the turn its player sees and may arrive when
//! that turn is long over.

use diddy_spec::{Model, Rule, check};
use serde_json::{Value, json};

use super::*;

/// The big blind is short of the blind, so that it is all-in from the start and makes a side
/// pot.
const STACKS: [u64; 3] = [35, 60, 8];
const PLAYERS: [PlayerId; 3] = [PlayerId(0), PlayerId(1), PlayerId(2)];

struct Room {
    hands: u64,
    /// How many moves the players make themselves; the clock makes the others.
    moves: u8,
}

#[derive(Clone, Debug)]
struct State {
    game: Poker,
    now: u64,
    /// The move on its way to the host: who sent it, for which turn, and what.
    sent: Option<(PlayerId, u64, &'static str)>,
    moves: u8,
    /// Who left; once is enough.
    gone: Option<PlayerId>,
    /// The chips brought to the table; whoever leaves finds theirs again.
    chips: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Send(&'static str),
    Arrive,
    /// The clock of the host fires before anything is due.
    Tick,
    TimeIsUp,
    Leave(PlayerId),
    ComeBack,
    Rebuy(PlayerId),
}

/// The cards depend only on the number of the hand: the same step always gives the same.
fn with_ctx<T>(now: u64, hand: u64, run: impl FnOnce(&mut Ctx<'_>) -> T) -> T {
    let mut seed = hand + 7;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        ((seed >> 33) % n as u64) as usize
    };
    run(&mut Ctx {
        now,
        pick: &mut pick,
    })
}

fn table(s: &State) -> &Table {
    &s.game.0
}

fn message(table: &Table, turn: u64, kind: &str) -> Value {
    let to = table
        .to_act
        .and_then(|seat| table.raise_range(seat))
        .map(|(least, _)| least);
    match kind {
        "raise" => {
            let kind = if table.bet == Chips::ZERO {
                "bet"
            } else {
                "raise"
            };
            json!({ "do": kind, "turn": turn, "to": to })
        }
        kind => json!({ "do": kind, "turn": turn }),
    }
}

impl Model for Room {
    type State = State;
    type Action = Action;
    const MAX_STATES: usize = 200_000;

    fn start(&self) -> State {
        let options = Options {
            stack: 30,
            ..Options::default()
        };
        let mut table = Table::seated(options, &PLAYERS);
        for (seat, stack) in table.seats.iter_mut().zip(STACKS) {
            seat.stack = Chips(stack);
        }
        with_ctx(0, 0, |ctx| table.deal(ctx));
        State {
            game: Poker(table),
            now: 0,
            sent: None,
            moves: 0,
            gone: None,
            chips: STACKS.iter().sum(),
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let table = table(s);
        let mut actions = vec![Action::Tick];
        // A turn without a seat breaks a rule; no panic here, so that the rule says so.
        if let Some(seat) = table.to_act.filter(|&seat| seat < table.seats.len()) {
            actions.push(Action::TimeIsUp);
            if s.sent.is_none() && s.moves < self.moves {
                let owes = table.to_call(seat) > Chips::ZERO;
                actions.push(Action::Send(if owes { "call" } else { "check" }));
                actions.extend(["fold", "all_in"].map(Action::Send));
                if table.may_raise(seat) {
                    actions.push(Action::Send("raise"));
                }
            }
        } else if table.can_deal() && table.hand < self.hands {
            actions.push(Action::TimeIsUp);
        }
        if s.sent.is_some() {
            actions.push(Action::Arrive);
        }
        match s.gone {
            None => actions.extend(PLAYERS.map(Action::Leave)),
            Some(player) if table.seat_of(player).is_none_or(|i| table.seats[i].left) => {
                actions.push(Action::ComeBack);
            }
            Some(_) => {}
        }
        actions.extend(
            (0..table.seats.len())
                .filter(|&seat| table.seats[seat].stack == Chips::ZERO)
                .map(|seat| Action::Rebuy(table.seats[seat].player)),
        );
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Arrive | Action::TimeIsUp)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let (now, hand) = (s.now, table(s).hand);
        match *action {
            Action::Send(kind) => {
                let table = table(s);
                let player = table.seats[table.to_act.expect("a turn")].player;
                s.sent = Some((player, table.turn, kind));
                s.moves += 1;
            }
            Action::Arrive => {
                let (player, turn, kind) = s.sent.take().expect("under way");
                let message = message(table(s), turn, kind);
                // Refused or not: the rules say what must hold either way.
                let _ = with_ctx(now, hand, |ctx| s.game.act(player, &message, ctx));
            }
            Action::Tick => {
                with_ctx(now, hand, |ctx| s.game.tick(ctx));
            }
            Action::TimeIsUp => {
                let table = table(s);
                let due = if table.running() {
                    table.deadline
                } else {
                    table.next_hand_at
                };
                s.now = now.max(due);
                with_ctx(s.now, hand, |ctx| s.game.tick(ctx));
            }
            Action::Leave(player) => {
                s.gone = Some(player);
                with_ctx(now, hand, |ctx| s.game.leave(player, ctx));
            }
            Action::ComeBack => {
                let player = s.gone.expect("gone");
                let _ = with_ctx(now, hand, |ctx| s.game.join(player, ctx));
            }
            Action::Rebuy(player) => {
                let message = json!({ "do": "rebuy" });
                if with_ctx(now, hand, |ctx| s.game.act(player, &message, ctx)).is_ok() {
                    s.chips += table(s).options.stack;
                }
            }
        }
    }

    /// `T` is the table, `turn` its turn and `t` the time.
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "no chip appears or vanishes",
                "□ Σ (stack + in the pots) + Σ kept for who left = brought",
                |_, s: &State| {
                    let seats = table(s).seats.iter();
                    let chips: u64 = seats.map(|seat| seat.stack.0 + seat.put_in.0).sum();
                    let kept: u64 = table(s).balances.values().map(|chips| chips.0).sum();
                    chips + kept == s.chips
                },
            ),
            Rule::step(
                "a folded hand gets nothing back",
                "□ (running ∧ dealt(p) ∧ (folded(p) ∨ leaves(p)) ⇒ chips′(p) ≤ chips(p))",
                |_, s: &State, action: &Action, after: &State| {
                    let (before, after) = (table(s), table(after));
                    let mut out = before.seats.iter().filter(|seat| {
                        let leaves = *action == Action::Leave(seat.player);
                        before.running() && seat.hole.is_some() && (seat.folded || leaves)
                    });
                    out.all(|seat| {
                        let chips = match after.seat_of(seat.player) {
                            Some(i) => Some(&after.seats[i].stack),
                            None => after.balances.get(&seat.player),
                        };
                        chips.is_some_and(|chips| *chips <= seat.stack)
                    })
                },
            ),
            Rule::step(
                "a move for another turn does nothing",
                "□ (arrives(m) ∧ m.turn ≠ turn ⇒ T′ = T)",
                |_, s: &State, action: &Action, after: &State| {
                    *action != Action::Arrive
                        || s.sent.is_none_or(|(_, turn, _)| turn == table(s).turn)
                        || format!("{:?}", s.game) == format!("{:?}", after.game)
                },
            ),
            Rule::step(
                "the clock acts only when the time is up",
                "□ (tick ∧ t < deadline ⇒ T′ = T)",
                |_, s: &State, action: &Action, after: &State| {
                    *action != Action::Tick
                        || !table(s).running()
                        || format!("{:?}", s.game) == format!("{:?}", after.game)
                },
            ),
            Rule::always(
                "somebody can always go on",
                "□ (running ⇒ the one to act holds cards and chips, and has time left)",
                |_, s: &State| {
                    let table = table(s);
                    !table.running()
                        || table
                            .to_act
                            .and_then(|seat| table.seats.get(seat))
                            .is_some_and(|seat| seat.live() && seat.stack > Chips::ZERO)
                            && table.deadline > s.now
                },
            ),
            Rule::step(
                "chips are bought only without cards in a running hand",
                "□ (rebuy(p) ∧ T′ ≠ T ⇒ stack(p) = 0 ∧ ¬(running ∧ dealt(p)))",
                |_, s: &State, action: &Action, after: &State| {
                    let Action::Rebuy(player) = *action else {
                        return true;
                    };
                    let table = table(s);
                    format!("{:?}", s.game) == format!("{:?}", after.game)
                        || table.seat_of(player).is_some_and(|i| {
                            let seat = &table.seats[i];
                            seat.stack == Chips::ZERO && !(table.running() && seat.hole.is_some())
                        })
                },
            ),
            Rule::always(
                "only hands still held win",
                "□ (p wins a pot ⇒ ¬folded(p))",
                |_, s: &State| {
                    let table = table(s);
                    let mut pots = table.outcome.iter().flat_map(|outcome| &outcome.pots);
                    pots.all(|pot| {
                        pot.winners.iter().all(|share| {
                            let seat = table.seat_of(share.player);
                            seat.is_none_or(|i| !table.seats[i].folded)
                        })
                    })
                },
            ),
            Rule::step(
                "a hand nobody called stays hidden",
                "□ (the hand ends ∧ shown′ ≠ ∅ ⇒ two or more held cards)",
                |_, s: &State, _, after: &State| {
                    let (before, after) = (table(s), table(after));
                    let shown = after.outcome.as_ref().map_or(0, |o| o.shown.len());
                    !before.running()
                        || shown == 0
                        || after.seats.iter().filter(|seat| seat.live()).count() >= 2
                },
            ),
            Rule::always(
                "no card is public but the board and the shown hands",
                "□ cards(public) ⊆ board ∪ shown",
                |_, s: &State| {
                    let table = table(s);
                    let public = s.game.public().to_string();
                    let shown = table.outcome.iter().flat_map(|outcome| &outcome.shown);
                    let allowed: Vec<_> = shown
                        .flat_map(|hand| hand.cards)
                        .chain(table.board.iter().copied())
                        .collect();
                    let mut deck = crate::cards::Deck::new(1);
                    std::iter::from_fn(|| deck.deal()).all(|card| {
                        allowed.contains(&card) || !public.contains(&format!("\"{card}\""))
                    })
                },
            ),
            Rule::settled(
                "every hand comes to an end",
                "◇□ state = over",
                |_, s: &State| !table(s).running(),
            ),
            Rule::possible(
                "there is a side pot",
                "∃◇ |pots| > 1",
                |_, s: &State| table(s).outcome.as_ref().is_some_and(|o| o.pots.len() > 1),
            ),
            Rule::possible(
                "a move arrives late",
                "∃◇ m under way ∧ m.turn < turn",
                |_, s: &State| s.sent.is_some_and(|(_, turn, _)| turn < table(s).turn),
            ),
            Rule::possible(
                "a hand is dealt to somebody who bought chips",
                "∃◇ hand > 1 ∧ brought > at the start",
                |_, s: &State| table(s).hand > 1 && s.chips > STACKS.iter().sum(),
            ),
        ]
    }
}

#[test]
fn moves_clock_and_players_in_every_order() {
    check(&Room { hands: 2, moves: 2 });
}
