//! European roulette (#834), 1 to 10 players against the bank, play chips. The game is the
//! bank; it has no chips of its own and cannot go broke.
//!
//! Rounds follow each other, each in three phases:
//!
//! 1. `betting`: everybody puts chips on the layout at the same time. It ends when the time is
//!    up, or when everybody at the table is ready and somebody has chips on the layout (`ready`
//!    without chips means sitting this round out). If nobody bet when the time is up, a new
//!    betting time starts, without a spin.
//! 2. `spinning`, 6 seconds: the number was drawn when betting closed and is public now, so that
//!    every page can turn its wheel to it. Stacks do not change yet.
//! 3. `result`, 6 seconds: the winnings are in the stacks, the chips still lie on the layout.
//!    Then the next betting opens.
//!
//! One zero, numbers 0 to 36. A winning bet comes back together with what it won:
//!
//! | kind | numbers | pays |
//! |---|---|---|
//! | `straight` | 1 | 35:1 |
//! | `split` | 2, side by side on the layout, or 0 with 1, 2 or 3 | 17:1 |
//! | `street` | a row of 3, or the trios 0-1-2 and 0-2-3 | 11:1 |
//! | `corner` | a square of 4, or the first four 0-1-2-3 | 8:1 |
//! | `line` | two rows of 3 | 5:1 |
//! | `dozen1` `dozen2` `dozen3` | 1-12, 13-24, 25-36 | 2:1 |
//! | `column1` `column2` `column3` | 1-34, 2-35, 3-36 in steps of 3 | 2:1 |
//! | `red` `black` `even` `odd` `low` `high` | 18; `low` is 1-18, `high` 19-36 | 1:1 |
//!
//! All outside bets (`dozen1` and below) lose on zero.
//!
//! Who leaves while betting is open takes their chips along, later the bets are lost; either way
//! the seat is gone at once, and whoever comes back has the stack they left with. Who joins during
//! a spin bets from the next round; an eleventh is `table_full`.
//!
//! All chip amounts are whole numbers, players are their [`PlayerId`] as a number and times are
//! milliseconds since the epoch.
//!
//! # Options
//!
//! An object or `null`; every field may be left out. Anything else, unknown fields included,
//! is [`Refusal::BadOptions`].
//!
//! ```json
//! { "stack": 1000, "min_chip": 5, "max_bet": 1000, "bet_seconds": 30 }
//! ```
//!
//! `stack` is 10 to 1 000 000, `min_chip` (the least one bet may add) 1 to `stack`, `max_bet`
//! (all of a player's bets of one spin together) `min_chip` to 1 000 000, `bet_seconds` 5 to
//! 600.
//!
//! # Actions
//!
//! ```json
//! { "do": "bet",   "round": 3, "kind": "split", "numbers": [17, 20], "amount": 25 }
//! { "do": "bet",   "round": 3, "kind": "red", "amount": 25 }
//! { "do": "clear", "round": 3 }
//! { "do": "ready", "round": 3 }
//! { "do": "rebuy", "round": 3 }
//! ```
//!
//! `round` is the `round` of the public view the action was made for; with any other, and while
//! no bets are taken, it is `not_allowed`, so that a late message never acts in a later round.
//!
//! * `bet` adds `amount` to what the player has on that spot. Inside bets give the covered
//!   `numbers` in any order, outside bets give none. A spot the layout does not have (a split of
//!   3 and 4) is `bad_action`. Refusals: `bet_too_small` (below `min_chip`), `bet_too_large`
//!   (more than `max_bet` in all), `not_enough_chips`, and `not_allowed` for a 21st different
//!   spot.
//! * `clear` takes all of the player's chips back; `not_allowed` without any.
//! * `ready`: `not_allowed` if already ready. Betting, clearing and buying chips make a player
//!   not ready again.
//! * `rebuy` gives a new starting stack to a player with fewer chips than `min_chip` and none on
//!   the layout (`can_rebuy` in their seat).
//!
//! Anything else is `bad_action`, and `not_seated` for whoever is not at the table.
//!
//! # Public view
//!
//! ```json
//! {
//!   "round": 3,
//!   "phase": "result",
//!   "deadline": 1700000000000,
//!   "options": { "stack": 1000, "min_chip": 5, "max_bet": 1000, "bet_seconds": 30 },
//!   "number": 17,
//!   "color": "black",
//!   "seats": [
//!     { "player": 1, "stack": 1400, "bets": [["split", [17, 20], 25], ["red", [], 10]],
//!       "ready": false, "can_rebuy": false }
//!   ],
//!   "winnings": [ { "player": 1, "bet": 35, "won": 450 } ],
//!   "history": [0, 32, 17]
//! }
//! ```
//!
//! * `round` counts the betting times and only goes up.
//! * `phase`: `betting`, `spinning` or `result`; `deadline` is when it ends: betting closes, the
//!   wheel stops, the next betting opens. Spinning and result last 6 seconds.
//! * `number` and `color` (`green`, `red`, `black`): `null` while betting.
//! * `seats` in table order. `stack` is what is not on the layout. `bets` are
//!   `[kind, numbers, amount]`, one per spot, `numbers` ascending and empty for outside bets; in
//!   `result` they are settled and still shown. `ready` only means something while betting.
//! * `winnings`: of the last spin, one entry for each player who had bet and is still there:
//!   `bet` is what they had on the layout, `won` what came back (winning bets included, 0 if
//!   all lost). Filled in `result`, kept while the next betting is open, else empty.
//! * `history`: the last 12 numbers that came up, the newest last. The number of the running
//!   spin is added when the wheel stops.
//!
//! # Private view
//!
//! None: there is nothing to hide.

mod layout;
#[cfg(test)]
mod spec;
mod table;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use self::layout::{Kind, Spot};
use self::table::{Phase, Table};
use crate::chips::Chips;
use crate::game::{Ctx, Game, PlayerId, Refusal};

/// What the host chose when opening the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    stack: u64,
    min_chip: u64,
    max_bet: u64,
    bet_seconds: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            stack: 1_000,
            min_chip: 5,
            max_bet: 1_000,
            bet_seconds: 30,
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
            && (1..=options.stack).contains(&options.min_chip)
            && (options.min_chip..=1_000_000).contains(&options.max_bet)
            && (5..=600).contains(&options.bet_seconds);
        sane.then_some(options).ok_or(Refusal::BadOptions)
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Action {
    Bet {
        round: u64,
        kind: Kind,
        #[serde(default)]
        numbers: Vec<u8>,
        amount: Chips,
    },
    Clear {
        round: u64,
    },
    Ready {
        round: u64,
    },
    Rebuy {
        round: u64,
    },
}

/// A roulette table.
#[derive(Clone, Debug)]
pub(crate) struct Roulette(Table);

impl Roulette {
    /// `players` are 1 to 10 different ones, as [`crate::game::create`] checks.
    pub(crate) fn new(
        options: &Value,
        players: &[PlayerId],
        ctx: &mut Ctx<'_>,
    ) -> Result<Self, Refusal> {
        let options = Options::read(options)?;
        Ok(Self(Table::new(options, players, ctx.now)))
    }
}

impl Game for Roulette {
    fn act(&mut self, player: PlayerId, action: &Value, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if !action.is_object() {
            return Err(Refusal::BadAction);
        }
        let action = Action::deserialize(action).map_err(|_| Refusal::BadAction)?;
        let table = &mut self.0;
        let seat = table.seat_of(player).ok_or(Refusal::NotSeated)?;
        let round = match action {
            Action::Bet { round, .. }
            | Action::Clear { round }
            | Action::Ready { round }
            | Action::Rebuy { round } => round,
        };
        // A message that comes late must not act in a later round.
        if table.phase != Phase::Betting || round != table.round {
            return Err(Refusal::NotAllowed);
        }
        match action {
            Action::Bet {
                kind,
                numbers,
                amount,
                ..
            } => {
                let spot = Spot::new(kind, &numbers).ok_or(Refusal::BadAction)?;
                table.bet(seat, spot, amount)
            }
            Action::Clear { .. } => table.clear(seat),
            Action::Ready { .. } => table.ready(seat, ctx),
            Action::Rebuy { .. } => table.rebuy(seat),
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool {
        self.0.tick(ctx)
    }

    fn join(&mut self, player: PlayerId, _ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        self.0.join(player)
    }

    fn leave(&mut self, player: PlayerId, ctx: &mut Ctx<'_>) {
        self.0.leave(player, ctx);
    }

    fn public(&self) -> Value {
        public(&self.0)
    }

    fn private(&self, _player: PlayerId) -> Option<Value> {
        None
    }
}

/// The public view, as the module documentation describes it.
fn public(table: &Table) -> Value {
    let seats: Vec<Value> = table
        .seats
        .iter()
        .enumerate()
        .map(|(index, seat)| {
            let bets: Vec<Value> = seat
                .bets
                .iter()
                .map(|bet| json!([bet.spot.kind, bet.spot.numbers(), bet.amount]))
                .collect();
            json!({
                "player": seat.player,
                "stack": seat.stack,
                "bets": bets,
                "ready": seat.ready,
                "can_rebuy": table.can_rebuy(index),
            })
        })
        .collect();
    json!({
        "round": table.round,
        "phase": table.phase,
        "deadline": table.deadline,
        "options": table.options,
        "number": table.number,
        "color": table.number.map(layout::color),
        "seats": seats,
        "winnings": table.winnings,
        "history": table.history,
    })
}
