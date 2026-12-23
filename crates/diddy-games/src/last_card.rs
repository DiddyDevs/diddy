//! "Last Card", a colour card game (#832), for 2 to 8 players.
//!
//! # The rules
//!
//! Everybody gets 7 of the 108 cards: in each of four colours one 0, two each of 1 to 9, two
//! skips, two reverses and two draw twos, and besides them four wild cards and four wild draw
//! fours. The first face-up card is a number.
//!
//! A turn is one card that matches the colour to follow, or the number or symbol of the top
//! card, or a wild card with which a colour is named. A wild draw four only goes if the hand has
//! nothing of the colour to follow. Instead of playing, one may draw one card (also while
//! holding one that goes) and then play exactly that one or pass; if it cannot be played the turn
//! ends by itself. Skip takes the next player's
//! turn, reverse turns the order round (with two players it is a skip), the draw cards make the
//! next player draw and miss their turn at once. A used up draw pile is made again from the
//! cards under the top card; if there are none, the player passes.
//!
//! Who plays down to one card calls "Last card!", with the play or right after it. Until the
//! next move of a turn (a play, a draw, a pass or the time running out), any other player of the
//! round may catch one who forgot, who then draws two. With two players a skip gives the one who
//! forgot the next move themselves, so catching is then a race against them.
//!
//! Who has no cards left wins the round and gets the points of what the others hold: numbers
//! their value, skip, reverse and draw two 20, the wild cards 50. A few seconds later the next
//! round is dealt to everybody at the table, the next seat starting. A player whose time is up
//! draws one card (unless they drew already) and passes. Whoever leaves has their cards put
//! under the draw pile; a round with one player left ends without a winner.
//!
//! # JSON
//!
//! The game is made with [`crate::game::create`] (`player_count`, `already_seated`,
//! `bad_options`); joining can be refused with `already_seated` or `table_full`.
//!
//! A card is a string: the colour's letter (`c` coral, `a` amber, `t` teal, `v` violet) followed
//! by `0` to `9`, `s` (skip), `r` (reverse) or `d` (draw two), e.g. `"c7"`, `"vd"`; `"w"` is a
//! wild card and `"w4"` a wild draw four. A colour is `"coral"`, `"amber"`, `"teal"` or
//! `"violet"`. A player is their number, times are milliseconds since the epoch.
//!
//! ## Options
//!
//! ```json
//! { "target": 0, "seconds": 30 }
//! ```
//!
//! Both may be left out (or the whole value be `null`). `target`: the points that win the match,
//! 0 to 10000, 0 (default) playing round after round. `seconds`: the time for a move, 5 to 300,
//! default 30. Anything else for these two is `bad_options`.
//!
//! ## Actions
//!
//! `turn` is the `turn` of the public view the action was made for.
//!
//! ```json
//! { "do": "play", "turn": 3, "card": "c7" }
//! { "do": "play", "turn": 3, "card": "w4", "colour": "teal", "call": true }
//! { "do": "draw", "turn": 3 }
//! { "do": "pass", "turn": 3 }
//! { "do": "call" }
//! { "do": "catch", "player": 2 }
//! ```
//!
//! `colour` is needed for `"w"` and `"w4"` and not allowed for the others. `call` may be left
//! out; it only counts if the play leaves one card. `call` and `catch` need no `turn`.
//!
//! Refusals:
//! - `bad_action`: not one of the above, or `colour` missing or too much.
//! - `not_seated`: the sender is not at the table.
//! - `not_your_turn`: `play`, `draw` or `pass` out of turn, between rounds, or with an old
//!   `turn`.
//! - `not_allowed`: the card is not in the hand or does not go, a second `draw`, a `pass`
//!   before drawing, another card than the drawn one, a `call` or `catch` there is nothing for.
//!
//! ## Public view
//!
//! ```json
//! {
//!   "phase": "playing",
//!   "turn": 3,
//!   "seats": [
//!     { "player": 1, "cards": 6, "points": 0, "called": false, "playing": true }
//!   ],
//!   "direction": 1,
//!   "current": 1,
//!   "drawn": false,
//!   "deadline": 1700000030000,
//!   "top": "w",
//!   "colour": "teal",
//!   "draw_pile": 80,
//!   "catch": null,
//!   "last": { "seq": 4, "event": "played", "player": 2, "card": "w", "colour": "teal",
//!             "hit": null, "drew": 0 },
//!   "result": null,
//!   "target": 0,
//!   "seconds": 30
//! }
//! ```
//!
//! - `phase`: `"playing"` or `"over"` (the result of a round is showing).
//! - `turn`: goes up with every new turn (a draw that leaves the player to decide is none) and
//!   never starts again while the table is open.
//! - `seats`: everybody at the table in the order they sit. `playing` is false for one who came
//!   during the round. `called` is true while they hold one card and have called it.
//! - `direction`: `1` in the order of `seats`, `-1` against it.
//! - `current`: whose turn it is, `null` when over. `drawn`: they have drawn and now play that
//!   card or pass.
//! - `deadline`: when the turn ends by itself, or when over the next round is dealt; `null` if
//!   there are too few players to deal.
//! - `top`: the top card. `colour`: the colour to follow, the named one after a wild card.
//! - `draw_pile`: how many cards it has.
//! - `catch`: who forgot to call and can be caught now, or `null`.
//! - `result`: `null` while playing, else `{ "winner": 1, "points": 74, "match": false }`.
//!   `winner` is `null` (and `points` 0) if the round ended because the others left. `match`:
//!   the winner reached the target; the points in `seats` start again with the next round.
//! - `last`: the last thing that happened, `seq` counting up. A play that ends the round stays
//!   `"played"`; the outcome is in `result`. Its `event` is one of
//!   - `"dealt"` with `player`, who starts;
//!   - `"played"` with `player`, `card`, `colour`, `hit` (who was skipped or had to draw, or
//!     `null`) and `drew` (how many `hit` drew);
//!   - `"drew"` with `player`, who drew a card that goes and has not yet decided;
//!   - `"passed"` with `player`, `drew` (0 or 1) and `timeout`;
//!   - `"called"` with `player`;
//!   - `"caught"` with `player` (who forgot), `by` and `drew`;
//!   - `"left"` with `player`.
//!
//! ## Private view
//!
//! `null` for spectators and for those who wait for the next round.
//!
//! ```json
//! { "hand": ["c2", "t9", "w"], "playable": ["c2", "w"], "drawn": null }
//! ```
//!
//! `hand` is sorted: coral, amber, teal, violet, each 0 to 9, skip, reverse, draw two; then the
//! wild cards. `playable` are the cards that can be played right now, each named once;
//! empty when it is not the player's turn. `drawn` is the card just drawn that may be played or
//! passed, or `null`.

mod card;
mod rules;
#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests;
mod wire;

use std::collections::VecDeque;

use serde::Deserialize as _;
use serde_json::{Value, json};

pub use card::{Card, Colour, Face, NotACard, deck};

use crate::cards::shuffle;
use crate::game::{Ctx, Game, GameKind, PlayerId, Refusal};
use rules::{Effect, Options};
use wire::{Action, Event, Noted};

const HAND: usize = 7;
/// What forgetting to call costs.
const CAUGHT_DRAWS: usize = 2;
/// How long the result of a round stays.
const RESULT_MS: u64 = 8_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seat {
    player: PlayerId,
    hand: Vec<Card>,
    points: u32,
    called: bool,
    /// In the round, not waiting for the next one.
    playing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Turn {
        player: PlayerId,
        /// Drawn this turn and playable.
        drawn: Option<Card>,
    },
    Over {
        winner: Option<PlayerId>,
        points: u32,
        match_won: bool,
    },
}

/// A table of Last Card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastCard {
    options: Options,
    /// In the order they sit.
    seats: Vec<Seat>,
    /// The next card first.
    draw: VecDeque<Card>,
    /// The cards under the top card.
    discard: Vec<Card>,
    top: Card,
    /// The colour to follow.
    colour: Colour,
    phase: Phase,
    turn: u64,
    backwards: bool,
    deadline: u64,
    /// Who started the round, or the seat before theirs once they left.
    starter: PlayerId,
    /// Who has one card, did not call it and can still be caught.
    forgot: Option<PlayerId>,
    last: Option<Noted>,
}

impl LastCard {
    /// Deals the first round; [`crate::game::create`] has checked the players.
    pub(crate) fn new(
        options: &Value,
        players: &[PlayerId],
        ctx: &mut Ctx<'_>,
    ) -> Result<Self, Refusal> {
        let options = Options::read(options)?;
        let Some(&first) = players.first() else {
            return Err(Refusal::PlayerCount);
        };
        let seats = players.iter().map(|&player| Seat {
            player,
            hand: Vec::new(),
            points: 0,
            called: false,
            playing: false,
        });
        let mut table = Self {
            options,
            seats: seats.collect(),
            draw: VecDeque::new(),
            discard: Vec::new(),
            top: Card::Wild,
            colour: Colour::Coral,
            phase: Phase::Over {
                winner: None,
                points: 0,
                match_won: false,
            },
            turn: 0,
            backwards: false,
            deadline: 0,
            starter: first,
            forgot: None,
            last: None,
        };
        table.deal(first, ctx);
        Ok(table)
    }

    fn seat(&self, player: PlayerId) -> Option<&Seat> {
        self.seats.iter().find(|seat| seat.player == player)
    }

    fn seat_mut(&mut self, player: PlayerId) -> Option<&mut Seat> {
        self.seats.iter_mut().find(|seat| seat.player == player)
    }

    /// Those in the round.
    fn playing(&self) -> impl Iterator<Item = &Seat> {
        self.seats.iter().filter(|seat| seat.playing)
    }

    /// The player `steps` turns after `player`, who is in the round.
    fn after(&self, player: PlayerId, steps: usize) -> PlayerId {
        let order: Vec<_> = self.playing().map(|seat| seat.player).collect();
        order
            .iter()
            .position(|&other| other == player)
            .map_or(player, |at| {
                order[rules::seat_after(at, steps, order.len(), self.backwards)]
            })
    }

    fn note(&mut self, event: Event) {
        let seq = self.last.map_or(0, |last| last.seq) + 1;
        self.last = Some(Noted { seq, event });
    }

    fn deal(&mut self, starter: PlayerId, ctx: &mut Ctx<'_>) {
        if let Phase::Over {
            match_won: true, ..
        } = self.phase
        {
            for seat in &mut self.seats {
                seat.points = 0;
            }
        }
        let mut cards = deck();
        shuffle(&mut cards, ctx.pick);
        self.draw = cards.into();
        self.discard.clear();
        for seat in &mut self.seats {
            *seat = Seat {
                player: seat.player,
                hand: self.draw.drain(..HAND).collect(),
                points: seat.points,
                called: false,
                playing: true,
            };
        }
        // As likely as putting back whatever is no number and shuffling until one comes up, but
        // it always ends.
        let numbers = self.draw.iter().filter(|card| card.is_number()).count();
        let chosen = (ctx.pick)(numbers);
        let at = self
            .draw
            .iter()
            .enumerate()
            .filter(|(_, card)| card.is_number())
            .nth(chosen)
            .map_or(0, |(at, _)| at);
        if let Some(first) = self.draw.remove(at) {
            self.top = first;
            self.colour = first.colour().unwrap_or(self.colour);
        }
        self.starter = starter;
        self.backwards = false;
        self.forgot.take();
        self.note(Event::Dealt { player: starter });
        self.start_turn(starter, ctx);
    }

    /// The seat after the one that started the last round.
    fn next_starter(&self) -> Option<PlayerId> {
        let last = self.seats.iter().position(|s| s.player == self.starter);
        let next = last.map_or(0, |last| (last + 1) % self.seats.len().max(1));
        self.seats.get(next).map(|seat| seat.player)
    }

    fn start_turn(&mut self, player: PlayerId, ctx: &Ctx<'_>) {
        self.turn += 1;
        self.phase = Phase::Turn {
            player,
            drawn: None,
        };
        self.deadline = ctx.now.saturating_add(self.options.seconds * 1_000);
    }

    /// The next card of the draw pile, made anew from the discards when it is used up.
    fn draw_card(&mut self, ctx: &mut Ctx<'_>) -> Option<Card> {
        if self.draw.is_empty() {
            shuffle(&mut self.discard, ctx.pick);
            self.draw.extend(self.discard.drain(..));
        }
        self.draw.pop_front()
    }

    /// Lets `player` draw `count` cards, or as many as there are; returns how many.
    fn give(&mut self, player: PlayerId, count: usize, ctx: &mut Ctx<'_>) -> usize {
        for drawn in 0..count {
            let Some(card) = self.draw_card(ctx) else {
                return drawn;
            };
            if let Some(seat) = self.seat_mut(player) {
                seat.hand.push(card);
                seat.called = false;
            }
        }
        count
    }

    /// Somebody made the next move: who forgot to call got away.
    fn close_catch_window(&mut self) {
        self.forgot = None;
    }

    /// The card drawn this turn, if `player` may move with an action made for `turn`.
    fn on_turn(&self, player: PlayerId, turn: u64) -> Result<Option<Card>, Refusal> {
        match self.phase {
            Phase::Turn {
                player: current,
                drawn,
            } if current == player => {
                if turn != self.turn {
                    return Err(Refusal::NotYourTurn);
                }
                Ok(drawn)
            }
            _ => Err(Refusal::NotYourTurn),
        }
    }

    fn play(
        &mut self,
        player: PlayerId,
        turn: u64,
        card: Card,
        named: Option<Colour>,
        call: bool,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), Refusal> {
        let drawn = self.on_turn(player, turn)?;
        let hand = self.seat(player).map_or(&[][..], |seat| &seat.hand);
        let Some(held) = hand.iter().position(|&held| held == card) else {
            return Err(Refusal::NotAllowed);
        };
        if drawn.is_some_and(|drawn| drawn != card)
            || !rules::may_play(card, self.top, self.colour, hand)
        {
            return Err(Refusal::NotAllowed);
        }
        let colour = match (card.colour(), named) {
            (Some(own), None) => own,
            (None, Some(named)) => named,
            _ => return Err(Refusal::BadAction),
        };

        self.close_catch_window();
        let mut left = 0;
        if let Some(seat) = self.seat_mut(player) {
            seat.hand.remove(held);
            left = seat.hand.len();
            seat.called = left == 1 && call;
        }
        self.discard.push(self.top);
        self.top = card;
        self.colour = colour;

        let (hit, drew, next) = match rules::effect(card, self.playing().count()) {
            Effect::Next => (None, 0, self.after(player, 1)),
            Effect::Reverse => {
                self.backwards = !self.backwards;
                (None, 0, self.after(player, 1))
            }
            Effect::Skip => (Some(self.after(player, 1)), 0, self.after(player, 2)),
            Effect::Draw(count) => {
                let hit = self.after(player, 1);
                let drew = self.give(hit, count, ctx);
                (Some(hit), drew, self.after(player, 2))
            }
        };
        self.note(Event::Played {
            player,
            card,
            colour,
            hit,
            drew,
        });
        if left == 0 {
            self.finish(Some(player), ctx);
        } else {
            if left == 1 {
                self.forgot = (!call).then_some(player);
            }
            self.start_turn(next, ctx);
        }
        Ok(())
    }

    fn draw(&mut self, player: PlayerId, turn: u64, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if self.on_turn(player, turn)?.is_some() {
            return Err(Refusal::NotAllowed);
        }
        self.close_catch_window();
        let drew = self.give(player, 1, ctx);
        let goes = self.seat(player).and_then(|seat| {
            let card = *seat.hand.last().filter(|_| drew == 1)?;
            rules::may_play(card, self.top, self.colour, &seat.hand).then_some(card)
        });
        if goes.is_some() {
            self.phase = Phase::Turn {
                player,
                drawn: goes,
            };
            self.note(Event::Drew { player });
        } else {
            self.pass_on(player, drew, false, ctx);
        }
        Ok(())
    }

    fn pass(&mut self, player: PlayerId, turn: u64, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if self.on_turn(player, turn)?.is_none() {
            return Err(Refusal::NotAllowed);
        }
        self.close_catch_window();
        self.pass_on(player, 0, false, ctx);
        Ok(())
    }

    fn pass_on(&mut self, player: PlayerId, drew: usize, timeout: bool, ctx: &Ctx<'_>) {
        self.note(Event::Passed {
            player,
            drew,
            timeout,
        });
        let next = self.after(player, 1);
        self.start_turn(next, ctx);
    }

    fn call(&mut self, player: PlayerId) -> Result<(), Refusal> {
        if self.forgot != Some(player) {
            return Err(Refusal::NotAllowed);
        }
        self.forgot.take();
        if let Some(seat) = self.seat_mut(player) {
            seat.called = true;
        }
        self.note(Event::Called { player });
        Ok(())
    }

    fn catch(
        &mut self,
        by: PlayerId,
        forgetful: PlayerId,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), Refusal> {
        let in_round = self.seat(by).is_some_and(|seat| seat.playing);
        if !in_round || by == forgetful || self.forgot != Some(forgetful) {
            return Err(Refusal::NotAllowed);
        }
        self.forgot.take();
        let drew = self.give(forgetful, CAUGHT_DRAWS, ctx);
        self.note(Event::Caught {
            player: forgetful,
            by,
            drew,
        });
        Ok(())
    }

    /// Ends the round; without a winner nobody gets points.
    fn finish(&mut self, winner: Option<PlayerId>, ctx: &Ctx<'_>) {
        let held = self.playing().flat_map(|seat| &seat.hand);
        let points = winner.map_or(0, |_| held.map(|&card| rules::points(card)).sum());
        let target = self.options.target;
        let mut match_won = false;
        if let Some(seat) = winner.and_then(|winner| self.seat_mut(winner)) {
            seat.points = seat.points.saturating_add(points);
            match_won = target > 0 && seat.points >= target;
        }
        self.forgot.take();
        self.phase = Phase::Over {
            winner,
            points,
            match_won,
        };
        self.deadline = ctx.now.saturating_add(RESULT_MS);
    }
}

impl Game for LastCard {
    fn act(&mut self, player: PlayerId, action: &Value, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        let action = Action::deserialize(action).map_err(|_| Refusal::BadAction)?;
        if self.seat(player).is_none() {
            return Err(Refusal::NotSeated);
        }
        match action {
            Action::Play {
                turn,
                card,
                colour,
                call,
            } => self.play(player, turn, card, colour, call, ctx),
            Action::Draw { turn } => self.draw(player, turn, ctx),
            Action::Pass { turn } => self.pass(player, turn, ctx),
            Action::Call => self.call(player),
            Action::Catch { player: forgetful } => self.catch(player, forgetful, ctx),
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool {
        if ctx.now < self.deadline {
            return false;
        }
        match self.phase {
            Phase::Turn { player, drawn } => {
                self.close_catch_window();
                let drew = match drawn {
                    Some(_) => 0,
                    None => self.give(player, 1, ctx),
                };
                self.pass_on(player, drew, true, ctx);
            }
            Phase::Over { .. } => {
                let enough = *GameKind::LastCard.players().start();
                let Some(starter) = self.next_starter().filter(|_| self.seats.len() >= enough)
                else {
                    return false;
                };
                self.deal(starter, ctx);
            }
        }
        true
    }

    fn join(&mut self, player: PlayerId, _ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if self.seat(player).is_some() {
            return Err(Refusal::AlreadySeated);
        }
        if self.seats.len() >= *GameKind::LastCard.players().end() {
            return Err(Refusal::TableFull);
        }
        self.seats.push(Seat {
            player,
            hand: Vec::new(),
            points: 0,
            called: false,
            playing: false,
        });
        Ok(())
    }

    fn leave(&mut self, player: PlayerId, ctx: &mut Ctx<'_>) {
        let Some(at) = self.seats.iter().position(|seat| seat.player == player) else {
            return;
        };
        let next = match self.phase {
            Phase::Turn {
                player: current, ..
            } if current == player => Some(self.after(player, 1)),
            _ => None,
        };
        if self.starter == player {
            let before = (at + self.seats.len() - 1) % self.seats.len();
            self.starter = self.seats[before].player;
        }
        let seat = self.seats.remove(at);
        self.draw.extend(seat.hand);
        self.forgot.take_if(|forgot| *forgot == player);
        self.note(Event::Left { player });
        if seat.playing && matches!(self.phase, Phase::Turn { .. }) {
            if self.playing().count() < *GameKind::LastCard.players().start() {
                self.finish(None, ctx);
            } else if let Some(next) = next {
                self.start_turn(next, ctx);
            }
        }
    }

    fn public(&self) -> Value {
        let seats: Vec<_> = self
            .seats
            .iter()
            .map(|seat| {
                json!({
                    "player": seat.player,
                    "cards": seat.hand.len(),
                    "points": seat.points,
                    "called": seat.called,
                    "playing": seat.playing,
                })
            })
            .collect();
        let (phase, current, drawn, result) = match self.phase {
            Phase::Turn { player, drawn } => {
                ("playing", Some(player), drawn.is_some(), Value::Null)
            }
            Phase::Over {
                winner,
                points,
                match_won,
            } => {
                let result = json!({ "winner": winner, "points": points, "match": match_won });
                ("over", None, false, result)
            }
        };
        let waits = current.is_none() && self.seats.len() < *GameKind::LastCard.players().start();
        json!({
            "phase": phase,
            "turn": self.turn,
            "seats": seats,
            "direction": if self.backwards { -1 } else { 1 },
            "current": current,
            "drawn": drawn,
            "deadline": (!waits).then_some(self.deadline),
            "top": self.top,
            "colour": self.colour,
            "draw_pile": self.draw.len(),
            "catch": self.forgot,
            "last": self.last,
            "result": result,
            "target": self.options.target,
            "seconds": self.options.seconds,
        })
    }

    fn private(&self, player: PlayerId) -> Option<Value> {
        let seat = self.seat(player).filter(|seat| seat.playing)?;
        let mut hand = seat.hand.clone();
        hand.sort_unstable();
        let (mut playable, mut drawn) = (Vec::new(), None);
        if let Phase::Turn {
            player: current,
            drawn: just,
        } = self.phase
            && current == player
        {
            drawn = just;
            playable.extend(hand.iter().copied().filter(|&card| {
                just.is_none_or(|just| just == card)
                    && rules::may_play(card, self.top, self.colour, &hand)
            }));
            playable.dedup();
        }
        Some(json!({ "hand": hand, "playable": playable, "drawn": drawn }))
    }
}
