//! Texas Hold'em without limit (#831), 2 to 8 players, play chips.
//!
//! Hands follow each other. The first is dealt when the table opens; after a hand its result
//! stays for 7 seconds, then [`Game::tick`] deals the next one, as soon as two players have
//! chips. The big blind moves on by one player with chips each hand, small blind and button are
//! the two before it (heads-up the button is the small blind). In the first hand the first
//! player has the button.
//!
//! Who does not move in time checks if they can, else folds. Who leaves folds at once and loses
//! their seat when the hand is over; what they put in stays in the pots, unmatched chips too
//! (what no hand still held covers goes into the last pot). Coming back gives them their stack
//! again, before the hand is over their seat too. Who joins plays from the next hand, the first
//! time with a starting stack; a ninth is `table_full`.
//!
//! All chip amounts are whole numbers, players are their [`PlayerId`] as a number, times are
//! milliseconds since the epoch and cards are two characters, rank (`23456789TJQKA`) then suit
//! (`cdhs`).
//!
//! # Options
//!
//! An object or `null`; every field may be left out. Anything else, unknown fields included,
//! is [`Refusal::BadOptions`].
//!
//! ```json
//! { "stack": 1000, "small_blind": 5, "big_blind": 10, "move_seconds": 30 }
//! ```
//!
//! `stack` is 10 to 1 000 000, `big_blind` 1 to half the stack, `small_blind` 1 to the big
//! blind, `move_seconds` 5 to 600.
//!
//! # Actions
//!
//! ```json
//! { "do": "fold",   "turn": 7 }
//! { "do": "check",  "turn": 7 }
//! { "do": "call",   "turn": 7 }
//! { "do": "bet",    "turn": 7, "to": 40 }
//! { "do": "raise",  "turn": 7, "to": 80 }
//! { "do": "all_in", "turn": 7 }
//! { "do": "rebuy" }
//! ```
//!
//! `turn` is the `turn` of the public view the move was made for; any other, or a move out of
//! turn, is `not_your_turn`. `to` is what the player has in front of them on this street
//! afterwards, not what they add. `bet` is for a street without a bet, `raise` for one with a
//! bet (before the flop the big blind is one). Refusals: `bad_action`, `not_seated`,
//! `not_your_turn`, `not_allowed`, `bet_too_small`, `not_enough_chips`.
//!
//! `rebuy` gives a player without chips a new starting stack. It is allowed whenever they hold
//! no cards of a running hand (`can_rebuy` in their seat), and counts from the next deal.
//!
//! # Public view
//!
//! ```json
//! {
//!   "hand": 3,
//!   "turn": 17,
//!   "state": "flop",
//!   "options": { "stack": 1000, "small_blind": 5, "big_blind": 10, "move_seconds": 30 },
//!   "seats": [
//!     { "player": 1, "stack": 960, "bet": 20, "state": "playing", "has_cards": true,
//!       "can_rebuy": false }
//!   ],
//!   "button": 1,
//!   "small_blind": 2,
//!   "big_blind": 3,
//!   "board": ["As", "Kd", "2c"],
//!   "bet": 20,
//!   "pots": [ { "amount": 60, "players": [1, 2, 3] } ],
//!   "pot": 80,
//!   "to_act": { "player": 2, "deadline": 1700000000000, "to_call": 20,
//!               "min_raise_to": 40, "max_raise_to": 960, "can_all_in": true },
//!   "next_hand_at": null,
//!   "result": null
//! }
//! ```
//!
//! * `hand` counts the hands, `turn` the turns; both only go up.
//! * `state`: `preflop`, `flop`, `turn`, `river`, or `over` between hands.
//! * `seats` in table order. `bet` is what lies in front of them on this street. `state`:
//!   `playing`, `folded`, `all_in`, `waiting` (came during the hand, or between hands and not
//!   in the last one), `out` (no chips), `left` (gone, removed when the hand is over).
//!   `has_cards`: draw two cards face down (or the shown ones).
//! * `button`, `small_blind`, `big_blind`: of the running or last hand; `null` before there
//!   was one. After a hand they may name a player who has no seat any more.
//! * `bet`: the highest bet of this street. 0 means `bet` rather than `raise`.
//! * `pots`: the chips of earlier streets, main pot first, with those who can win each.
//!   `pot`: all chips of the hand, the bets of this street included. When `over`, `pots` is
//!   empty and `pot` 0.
//! * `to_act`: `null` when `over`. `to_call` is what calling costs (0: check is possible;
//!   never more than their stack). `min_raise_to` and `max_raise_to` are the bounds of `to`
//!   for `bet` or `raise`, both `null` if they may do neither. `max_raise_to` is all-in, and
//!   `min_raise_to` equals it when the stack is below a full raise. `can_all_in`: whether
//!   `all_in` is accepted.
//! * `next_hand_at`: when `over`, the time of the next deal; `null` while running and while
//!   fewer than two players have chips.
//! * `result`: `null` while a hand runs, then until the next deal:
//!
//! ```json
//! {
//!   "pots": [
//!     { "amount": 301, "players": [1, 2, 3],
//!       "winners": [ { "player": 2, "amount": 151 }, { "player": 3, "amount": 150 } ] }
//!   ],
//!   "shown": [
//!     { "player": 2, "cards": ["Ah", "Kc"], "category": "two_pair",
//!       "best": ["Ah", "As", "Kc", "Kd", "2c"] }
//!   ]
//! }
//! ```
//!
//! `shown` holds the hands that must be shown, in the order they are shown; it is empty when a
//! hand was won because all others folded. All winners of a showdown are in it, and `best` are
//! their winning five cards. `category`: `high_card`, `pair`, `two_pair`, `three_of_a_kind`,
//! `straight`, `flush`, `full_house`, `four_of_a_kind`, `straight_flush` (ace high: a royal
//! flush). Uncalled chips are back in their owner's stack and part of no pot.
//!
//! # Private view
//!
//! For a player who was dealt into the running or last hand, else none:
//!
//! ```json
//! { "hand": 3, "cards": ["As", "Kd"] }
//! ```

mod hand;
mod pots;
#[cfg(test)]
mod spec;
mod table;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use self::table::{Street, Table};
use crate::chips::Chips;
use crate::game::{Ctx, Game, PlayerId, Refusal};

/// What the host chose when opening the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    stack: u64,
    small_blind: u64,
    big_blind: u64,
    move_seconds: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            stack: 1_000,
            small_blind: 5,
            big_blind: 10,
            move_seconds: 30,
        }
    }
}

impl Options {
    fn read(value: &Value) -> Result<Self, Refusal> {
        let options = match value {
            Value::Null => Self::default(),
            // serde would also read the fields from an array.
            Value::Object(_) => Self::deserialize(value).map_err(|_| Refusal::BadOptions)?,
            _ => return Err(Refusal::BadOptions),
        };
        let sane = (10..=1_000_000).contains(&options.stack)
            && (1..=options.stack / 2).contains(&options.big_blind)
            && (1..=options.big_blind).contains(&options.small_blind)
            && (5..=600).contains(&options.move_seconds);
        sane.then_some(options).ok_or(Refusal::BadOptions)
    }
}

/// What the player whose turn it is wants to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Move {
    Fold,
    Check,
    Call,
    Bet { to: Chips },
    Raise { to: Chips },
    AllIn,
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Action {
    Fold { turn: u64 },
    Check { turn: u64 },
    Call { turn: u64 },
    Bet { turn: u64, to: Chips },
    Raise { turn: u64, to: Chips },
    AllIn { turn: u64 },
    Rebuy,
}

/// A table of Hold'em.
#[derive(Clone, Debug)]
pub(crate) struct Poker(Table);

impl Poker {
    /// `players` are 2 to 8 different ones, as [`crate::game::create`] checks.
    pub(crate) fn new(
        options: &Value,
        players: &[PlayerId],
        ctx: &mut Ctx<'_>,
    ) -> Result<Self, Refusal> {
        let options = Options::read(options)?;
        Ok(Self(Table::new(options, players, ctx)))
    }
}

impl Game for Poker {
    fn act(&mut self, player: PlayerId, action: &Value, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if !action.is_object() {
            return Err(Refusal::BadAction);
        }
        let action = Action::deserialize(action).map_err(|_| Refusal::BadAction)?;
        let table = &mut self.0;
        let seat = table
            .seat_of(player)
            .filter(|&seat| !table.seats[seat].left)
            .ok_or(Refusal::NotSeated)?;
        let (turn, chosen) = match action {
            Action::Rebuy => return table.rebuy(seat),
            Action::Fold { turn } => (turn, Move::Fold),
            Action::Check { turn } => (turn, Move::Check),
            Action::Call { turn } => (turn, Move::Call),
            Action::Bet { turn, to } => (turn, Move::Bet { to }),
            Action::Raise { turn, to } => (turn, Move::Raise { to }),
            Action::AllIn { turn } => (turn, Move::AllIn),
        };
        // A message that comes late must not act in a later turn.
        if table.to_act != Some(seat) || turn != table.turn {
            return Err(Refusal::NotYourTurn);
        }
        table.play(seat, chosen, ctx.now)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool {
        self.0.tick(ctx)
    }

    fn join(&mut self, player: PlayerId, _ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        self.0.join(player)
    }

    fn leave(&mut self, player: PlayerId, ctx: &mut Ctx<'_>) {
        self.0.leave(player, ctx.now);
    }

    fn public(&self) -> Value {
        public(&self.0)
    }

    fn private(&self, player: PlayerId) -> Option<Value> {
        let table = &self.0;
        let seat = &table.seats[table.seat_of(player)?];
        let cards = seat.hole.filter(|_| !seat.left)?;
        Some(json!({ "hand": table.hand, "cards": cards }))
    }
}

/// The public view, as the module documentation describes it.
fn public(table: &Table) -> Value {
    let running = table.running();
    let seats: Vec<Value> = table
        .seats
        .iter()
        .enumerate()
        .map(|(index, seat)| {
            let dealt = seat.hole.is_some();
            let state = if seat.left {
                "left"
            } else if running && dealt && seat.folded {
                "folded"
            } else if running && dealt && seat.stack == Chips::ZERO {
                "all_in"
            } else if seat.stack == Chips::ZERO {
                "out"
            } else if !dealt {
                "waiting"
            } else if seat.folded {
                "folded"
            } else {
                "playing"
            };
            json!({
                "player": seat.player,
                "stack": seat.stack,
                "bet": seat.bet,
                "state": state,
                "has_cards": seat.live(),
                "can_rebuy": table.can_rebuy(index),
            })
        })
        .collect();
    let mut collected = table.stakes();
    for (stake, seat) in collected.iter_mut().zip(&table.seats) {
        stake.amount = stake.amount.saturating_sub(seat.bet);
    }
    let pots: Vec<Value> = pots::pots(&collected)
        .into_iter()
        .map(|pot| {
            let players: Vec<_> = pot.seats.iter().map(|&i| table.seats[i].player).collect();
            json!({ "amount": pot.amount, "players": players })
        })
        .collect();
    let pot: Chips = table.seats.iter().map(|seat| seat.put_in).sum();
    let to_act = table.to_act.map(|index| {
        let seat = &table.seats[index];
        let to_call = table.to_call(index).min(seat.stack);
        let range = table.raise_range(index);
        json!({
            "player": seat.player,
            "deadline": table.deadline,
            "to_call": to_call,
            "min_raise_to": range.map(|(least, _)| least),
            "max_raise_to": range.map(|(_, most)| most),
            "can_all_in": seat.stack <= table.to_call(index) || range.is_some(),
        })
    });
    let next_hand_at =
        (table.street == Street::Over && table.can_deal()).then_some(table.next_hand_at);
    json!({
        "hand": table.hand,
        "turn": table.turn,
        "state": table.street,
        "options": table.options,
        "seats": seats,
        "button": table.button,
        "small_blind": table.small_blind,
        "big_blind": table.big_blind,
        "board": table.board,
        "bet": table.bet,
        "pots": pots,
        "pot": pot,
        "to_act": to_act,
        "next_hand_at": next_hand_at,
        "result": table.outcome,
    })
}
