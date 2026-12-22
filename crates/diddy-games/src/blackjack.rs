//! Blackjack against the bank (#833), one to seven players, six decks, play chips.
//!
//! Everybody bets together. A timeout skips a bet or stands on the current hand. A new
//! arrival waits until betting opens again. Leaving refunds an undealt bet, but forfeits
//! all hands in play. A returning player keeps the remaining stack. Empty betting periods
//! start a fresh round immediately. Results stay for seven seconds.
//!
//! The bank checks for blackjack before play and stands on all 17s. No insurance or
//! surrender. Split equal values up to four hands. Both get their second card at once.
//! Split aces stand, as does any 21. Double on any first two cards, even after splitting.
//! A split 21 is ordinary. Double and split each cost another bet, even at the table limit.
//!
//! # Options
//!
//! Object (all fields optional, defaults below) or `null`. Unknown fields, non-integers
//! and values outside the bounds are `bad_options`. Stack 10..=1_000_000, minimum 1..=stack,
//! maximum min_bet..=1_000_000, both times 5..=600 seconds.
//!
//! ```json
//! {"stack":1000,"min_bet":10,"max_bet":500,"bet_seconds":20,"move_seconds":20}
//! ```
//!
//! # Actions
//!
//! ```json
//! {"do":"bet","round":3,"amount":25}
//! {"do":"skip","round":3}
//! {"do":"rebuy","round":3}
//! {"do":"hit","turn":8}
//! {"do":"stand","turn":8}
//! {"do":"double","turn":8}
//! {"do":"split","turn":8}
//! ```
//!
//! Use the counters from the snapshot. Stale or out of turn is `not_your_turn`.
//! A rebuy replaces a stack below the minimum with the starting stack before choosing
//! bet or skip. Other refusals are `bad_action`, `not_seated`, `not_allowed`,
//! `bet_too_small`, `bet_too_large` and `not_enough_chips`.
//!
//! # Public view
//!
//! ```json
//! {
//!   "phase":"playing","round":3,"turn":8,"deadline":1700000000000,
//!   "options":{"stack":1000,"min_bet":10,"max_bet":500,"bet_seconds":20,"move_seconds":20},
//!   "bank":{"cards":["As",null],"value":11,"soft":true},
//!   "to_act":{"player":1,"hand":0,"moves":["hit","stand","double","split"]},
//!   "seats":[{"player":1,"stack":975,"bet":25,"last_bet":25,"state":"playing",
//!     "can_rebuy":false,"hands":[{"cards":["8d","8h"],"value":16,"soft":false,
//!       "bet":25,"state":"open","result":null}]}]
//! }
//! ```
//!
//! * `phase` is `betting`, `playing` or `over`. Deadline in epoch milliseconds for
//!   betting, the current move or the next round. Round counts betting periods from one,
//!   turn advances on a new decision or settlement. Only during play is `to_act` non-null, with
//!   numeric player id, zero-based hand and all legal moves.
//! * Cards are rank (23456789TJQKA) then suit (cdhs). Bank cards are empty before the
//!   deal, the hole card is null during play. Only visible cards count towards value.
//!   Soft means an ace counts as eleven.
//! * Seats in play order. State is `betting` (undecided), `bet`, `out` (sitting out),
//!   `waiting` (joined), `playing` (dealt) or `left` (forfeited, until replaced or next
//!   round). Bet is the initial stake this round, last_bet the latest accepted bet, 0
//!   for none. Stack excludes stakes and includes any payout.
//! * Hands in play order, each with its actual stake. State is `open`, `stand`, `bust`
//!   or `blackjack`. Only when over is result non-null, e.g. `{"outcome":"win","payout":50}`.
//!   Payout includes the stake. Loss (`loss`) returns zero, `draw` returns the stake,
//!   `win` twice the stake, `blackjack` 5/2 times the stake rounded down.
//!
//! No private view.

mod hand;
#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use self::hand::{Hand, Move, draw, score};
use crate::{Card, Chips, Ctx, Deck, Game, GameKind, PlayerId, Refusal};

const PAUSE_MS: u64 = 7_000;
const DECKS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    stack: Chips,
    min_bet: Chips,
    max_bet: Chips,
    bet_seconds: u64,
    move_seconds: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            stack: Chips(1000),
            min_bet: Chips(10),
            max_bet: Chips(500),
            bet_seconds: 20,
            move_seconds: 20,
        }
    }
}

impl Options {
    fn read(value: &Value) -> Result<Self, Refusal> {
        let options = match value {
            Value::Null => Self::default(),
            Value::Object(_) => Self::deserialize(value).map_err(|_| Refusal::BadOptions)?,
            _ => return Err(Refusal::BadOptions),
        };
        let valid = (10..=1_000_000).contains(&options.stack.0)
            && (1..=options.stack.0).contains(&options.min_bet.0)
            && (options.min_bet.0..=1_000_000).contains(&options.max_bet.0)
            && (5..=600).contains(&options.bet_seconds)
            && (5..=600).contains(&options.move_seconds);
        valid.then_some(options).ok_or(Refusal::BadOptions)
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Bet { round: u64, amount: Chips },
    Skip { round: u64 },
    Rebuy { round: u64 },
    Hit { turn: u64 },
    Stand { turn: u64 },
    Double { turn: u64 },
    Split { turn: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Betting,
    Bet,
    Out,
    Waiting,
    Playing,
    Left,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seat {
    player: PlayerId,
    stack: Chips,
    last_bet: Chips,
    bet: Chips,
    state: State,
    hands: Vec<Hand>,
}

impl Seat {
    fn new(player: PlayerId, stack: Chips) -> Self {
        Self {
            player,
            stack,
            last_bet: Chips::ZERO,
            bet: Chips::ZERO,
            state: State::Betting,
            hands: vec![],
        }
    }

    fn can_rebuy(&self, options: Options) -> bool {
        self.state == State::Betting && self.stack < options.min_bet
    }

    fn bet(&mut self, amount: Chips, options: Options) -> Result<(), Refusal> {
        if amount < options.min_bet {
            return Err(Refusal::BetTooSmall);
        }
        if amount > options.max_bet {
            return Err(Refusal::BetTooLarge);
        }
        self.stack = self
            .stack
            .checked_sub(amount)
            .ok_or(Refusal::NotEnoughChips)?;
        self.bet = amount;
        self.last_bet = amount;
        self.state = State::Bet;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Betting,
    Playing,
    Over,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Blackjack {
    options: Options,
    seats: Vec<Seat>,
    // Player ids are stable and bounded by the lobby for the life of this table.
    balances: BTreeMap<PlayerId, Chips>,
    shoe: Deck,
    bank: Vec<Card>,
    phase: Phase,
    round: u64,
    turn: u64,
    deadline: u64,
}

impl Blackjack {
    pub(crate) fn new(
        options: &Value,
        players: &[PlayerId],
        ctx: &mut Ctx<'_>,
    ) -> Result<Self, Refusal> {
        let options = Options::read(options)?;
        Ok(Self {
            options,
            seats: players
                .iter()
                .map(|&id| Seat::new(id, options.stack))
                .collect(),
            balances: BTreeMap::new(),
            shoe: Deck::shuffled(DECKS, ctx.pick),
            bank: vec![],
            phase: Phase::Betting,
            round: 1,
            turn: 0,
            deadline: ctx.now.saturating_add(options.bet_seconds * 1000),
        })
    }

    fn open(&mut self, ctx: &mut Ctx<'_>) {
        self.round += 1;
        self.phase = Phase::Betting;
        self.deadline = ctx.now.saturating_add(self.options.bet_seconds * 1000);
        self.bank.clear();
        self.seats.retain(|s| s.state != State::Left);
        for seat in &mut self.seats {
            seat.bet = Chips::ZERO;
            seat.state = State::Betting;
            seat.hands.clear();
        }
        if self.shoe.len() < DECKS * 52 / 4 {
            self.shoe = Deck::shuffled(DECKS, ctx.pick);
        }
    }

    fn close_if_ready(&mut self, ctx: &mut Ctx<'_>) {
        if !self.seats.iter().any(|s| s.state == State::Betting) {
            self.deal(ctx);
        }
    }

    fn deal(&mut self, ctx: &mut Ctx<'_>) {
        if !self.seats.iter().any(|s| s.state == State::Bet) {
            self.open(ctx);
            return;
        }
        for seat in &mut self.seats {
            match seat.state {
                State::Bet => {
                    seat.state = State::Playing;
                    seat.hands.push(Hand::new(seat.bet));
                }
                State::Betting => seat.state = State::Out,
                _ => {}
            }
        }
        for _ in 0..2 {
            for hand in self.seats.iter_mut().flat_map(|s| &mut s.hands) {
                hand.cards.push(draw(&mut self.shoe, ctx));
            }
            self.bank.push(draw(&mut self.shoe, ctx));
        }
        // Only an ace or a ten up can make 21 on the deal.
        if score(&self.bank).0 == 21 {
            self.finish(ctx);
        } else {
            self.advance(ctx);
        }
    }

    // Always the first unfinished hand. Removing a different seat cannot change the turn.
    fn active(&self) -> Option<(usize, usize)> {
        self.seats.iter().enumerate().find_map(|(i, s)| {
            if s.state != State::Playing {
                return None;
            }
            s.hands.iter().position(Hand::open).map(|h| (i, h))
        })
    }

    fn advance(&mut self, ctx: &mut Ctx<'_>) {
        if self.active().is_some() {
            self.phase = Phase::Playing;
            self.turn += 1;
            self.deadline = ctx.now.saturating_add(self.options.move_seconds * 1000);
        } else {
            self.finish(ctx);
        }
    }

    fn finish(&mut self, ctx: &mut Ctx<'_>) {
        let compare = self.seats.iter().any(|s| {
            s.state == State::Playing
                && s.hands
                    .iter()
                    .any(|h| !h.blackjack() && score(&h.cards).0 <= 21)
        });
        while compare && score(&self.bank).0 < 17 {
            self.bank.push(draw(&mut self.shoe, ctx));
        }
        let bank = score(&self.bank).0;
        for seat in &mut self.seats {
            for hand in &mut seat.hands {
                let result = hand.settle(
                    bank,
                    self.bank.len() == 2 && bank == 21,
                    seat.state == State::Left,
                );
                seat.stack = seat.stack.saturating_add(result.payout);
            }
        }
        self.turn += 1;
        self.phase = Phase::Over;
        self.deadline = ctx.now.saturating_add(PAUSE_MS);
    }

    fn play(
        &mut self,
        player: PlayerId,
        turn: u64,
        chosen: Move,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), Refusal> {
        let (i, h) = self.active().ok_or(Refusal::NotYourTurn)?;
        let seat = &mut self.seats[i];
        if seat.player != player || turn != self.turn {
            return Err(Refusal::NotYourTurn);
        }
        let moves = seat.hands[h].moves(seat.stack, seat.hands.len());
        if !moves.contains(&chosen) {
            return Err(Refusal::NotAllowed);
        }
        let hand = &mut seat.hands[h];
        if matches!(chosen, Move::Double | Move::Split) {
            seat.stack = seat.stack.saturating_sub(hand.bet);
        }
        match chosen {
            Move::Stand => hand.stood = true,
            Move::Hit | Move::Double => {
                hand.cards.push(draw(&mut self.shoe, ctx));
                if chosen == Move::Double {
                    hand.bet = hand.bet.saturating_mul(2);
                    hand.stood = true;
                }
            }
            Move::Split => {
                let other = hand.split(&mut self.shoe, ctx);
                seat.hands.insert(h + 1, other);
            }
        }
        self.advance(ctx);
        Ok(())
    }
}

impl Game for Blackjack {
    fn act(&mut self, player: PlayerId, action: &Value, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if !action.is_object() {
            return Err(Refusal::BadAction);
        }
        let action = Action::deserialize(action).map_err(|_| Refusal::BadAction)?;
        let seat = self
            .seats
            .iter_mut()
            .find(|s| s.player == player && s.state != State::Left)
            .ok_or(Refusal::NotSeated)?;
        if ctx.now >= self.deadline {
            return Err(Refusal::NotYourTurn);
        }
        let round = match action {
            Action::Hit { turn } => return self.play(player, turn, Move::Hit, ctx),
            Action::Stand { turn } => return self.play(player, turn, Move::Stand, ctx),
            Action::Double { turn } => return self.play(player, turn, Move::Double, ctx),
            Action::Split { turn } => return self.play(player, turn, Move::Split, ctx),
            Action::Bet { round, .. } | Action::Skip { round } | Action::Rebuy { round } => round,
        };
        if self.phase != Phase::Betting || round != self.round {
            return Err(Refusal::NotYourTurn);
        }
        if seat.state != State::Betting {
            return Err(Refusal::NotAllowed);
        }
        match action {
            Action::Bet { amount, .. } => seat.bet(amount, self.options)?,
            Action::Skip { .. } => seat.state = State::Out,
            Action::Rebuy { .. } if seat.can_rebuy(self.options) => seat.stack = self.options.stack,
            _ => return Err(Refusal::NotAllowed),
        }
        self.close_if_ready(ctx);
        Ok(())
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool {
        if ctx.now < self.deadline {
            return false;
        }
        match self.phase {
            Phase::Betting => self.deal(ctx),
            Phase::Playing => {
                if let Some((i, h)) = self.active() {
                    self.seats[i].hands[h].stood = true;
                    self.advance(ctx);
                }
            }
            Phase::Over => self.open(ctx),
        }
        true
    }

    fn join(&mut self, player: PlayerId, _ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if self
            .seats
            .iter()
            .any(|s| s.player == player && s.state != State::Left)
        {
            return Err(Refusal::AlreadySeated);
        }
        let full = self.seats.len() >= *GameKind::Blackjack.players().end();
        let replace = self
            .seats
            .iter()
            .position(|s| s.player == player)
            .or_else(|| self.seats.iter().position(|s| s.state == State::Left));
        if full && replace.is_none() {
            return Err(Refusal::TableFull);
        }
        let stack = self.balances.remove(&player).unwrap_or(self.options.stack);
        let mut seat = Seat::new(player, stack);
        seat.state = State::Waiting;
        if let Some(i) = replace {
            self.seats[i] = seat;
        } else {
            self.seats.push(seat);
        }
        Ok(())
    }

    fn leave(&mut self, player: PlayerId, ctx: &mut Ctx<'_>) {
        let Some(i) = self
            .seats
            .iter()
            .position(|s| s.player == player && s.state != State::Left)
        else {
            return;
        };
        let acting = self.active().is_some_and(|(index, _)| index == i);
        let seat = &mut self.seats[i];
        if seat.state == State::Bet {
            seat.stack = seat.stack.saturating_add(seat.bet);
        }
        self.balances.insert(player, seat.stack);
        if self.phase == Phase::Playing && !seat.hands.is_empty() {
            seat.state = State::Left;
            if acting {
                self.advance(ctx);
            }
        } else {
            self.seats.remove(i);
            if self.phase == Phase::Betting {
                self.close_if_ready(ctx);
            }
        }
    }

    fn public(&self) -> Value {
        let seats: Vec<_> = self
            .seats
            .iter()
            .map(|seat| {
                let hands: Vec<_> = seat.hands.iter().map(Hand::view).collect();
                json!({
                    "player": seat.player,
                    "stack": seat.stack,
                    "bet": seat.bet,
                    "last_bet": seat.last_bet,
                    "state": seat.state,
                    "can_rebuy": seat.can_rebuy(self.options),
                    "hands": hands,
                })
            })
            .collect();
        let to_act = self.active().map(|(i, h)| {
            let seat = &self.seats[i];
            json!({
                "player": seat.player,
                "hand": h,
                "moves": seat.hands[h].moves(seat.stack, seat.hands.len()),
            })
        });
        let hidden = self.phase == Phase::Playing;
        let visible = if hidden {
            &self.bank[..1]
        } else {
            &self.bank[..]
        };
        let (value, soft) = score(visible);
        let mut cards: Vec<_> = visible.iter().map(Some).collect();
        if hidden {
            cards.push(None);
        }
        json!({
            "phase": self.phase,
            "round": self.round,
            "turn": self.turn,
            "deadline": self.deadline,
            "options": self.options,
            "to_act": to_act,
            "seats": seats,
            "bank": { "cards": cards, "value": value, "soft": soft },
        })
    }

    fn private(&self, _player: PlayerId) -> Option<Value> {
        None
    }
}
