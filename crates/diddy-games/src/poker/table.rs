//! The rules: who sits where, whose turn it is, what a move does and who gets the pots.

use std::collections::BTreeMap;

use serde::Serialize;

use super::hand::{self, Category, Value};
use super::pots::{self, Stake};
use super::{Move, Options};
use crate::cards::{Card, Deck};
use crate::chips::Chips;
use crate::game::{Ctx, GameKind, PlayerId, Refusal};

/// How long the result of a hand stays before the next one is dealt.
pub(super) const PAUSE_MS: u64 = 7_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Street {
    Preflop,
    Flop,
    Turn,
    River,
    /// Between hands.
    Over,
}

#[derive(Clone, Debug)]
pub(super) struct Seat {
    pub player: PlayerId,
    pub stack: Chips,
    /// The cards of the current or last hand, if they were dealt in.
    pub hole: Option<[Card; 2]>,
    /// Put in on this street.
    pub bet: Chips,
    /// Put into the pots of this hand, `bet` included.
    pub put_in: Chips,
    pub folded: bool,
    /// The bet that stood when they last acted on this street.
    acted_at: Option<Chips>,
    /// Gone, and removed when the hand is over.
    pub left: bool,
}

impl Seat {
    fn new(player: PlayerId, stack: Chips) -> Self {
        Self {
            player,
            stack,
            hole: None,
            bet: Chips::ZERO,
            put_in: Chips::ZERO,
            folded: false,
            acted_at: None,
            left: false,
        }
    }

    /// Holds cards and has not folded.
    pub fn live(&self) -> bool {
        self.hole.is_some() && !self.folded
    }

    fn can_act(&self) -> bool {
        self.live() && self.stack > Chips::ZERO
    }

    fn pay(&mut self, amount: Chips) {
        let amount = amount.min(self.stack);
        self.stack = self.stack.saturating_sub(amount);
        self.bet = self.bet.saturating_add(amount);
        self.put_in = self.put_in.saturating_add(amount);
    }
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Share {
    pub player: PlayerId,
    pub amount: Chips,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct PotWon {
    pub amount: Chips,
    pub players: Vec<PlayerId>,
    pub winners: Vec<Share>,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Shown {
    pub player: PlayerId,
    pub cards: [Card; 2],
    pub category: Category,
    pub best: [Card; 5],
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Outcome {
    pub pots: Vec<PotWon>,
    /// The hands that had to be shown, in that order. None if all others folded.
    pub shown: Vec<Shown>,
}

#[derive(Clone, Debug)]
pub(super) struct Table {
    pub options: Options,
    /// In the order they sit.
    pub seats: Vec<Seat>,
    /// The stacks of those who left, for when they come back.
    pub balances: BTreeMap<PlayerId, Chips>,
    /// Counts the hands dealt.
    pub hand: u64,
    /// Counts the turns given.
    pub turn: u64,
    pub street: Street,
    deck: Deck,
    pub board: Vec<Card>,
    /// The bet to match on this street.
    pub bet: Chips,
    /// The size of the last full bet or raise: what the next raise has to add at least.
    full_raise: Chips,
    /// Who bet or raised last on this street.
    aggressor: Option<PlayerId>,
    /// Whose turn it is, by seat; some while a hand is running.
    pub to_act: Option<usize>,
    pub deadline: u64,
    pub button: Option<PlayerId>,
    pub small_blind: Option<PlayerId>,
    pub big_blind: Option<PlayerId>,
    /// The next big blind is the first player with chips after this one.
    rotation: Option<PlayerId>,
    /// When the next hand may be dealt.
    pub next_hand_at: u64,
    pub outcome: Option<Outcome>,
}

impl Table {
    /// Seats the players and deals the first hand.
    pub fn new(options: Options, players: &[PlayerId], ctx: &mut Ctx<'_>) -> Self {
        let mut table = Self::seated(options, players);
        table.deal(ctx);
        table
    }

    /// The players at their seats, before the first hand.
    pub fn seated(options: Options, players: &[PlayerId]) -> Self {
        Self {
            options,
            seats: players
                .iter()
                .map(|&player| Seat::new(player, Chips(options.stack)))
                .collect(),
            balances: BTreeMap::new(),
            hand: 0,
            turn: 0,
            street: Street::Over,
            deck: Deck::default(),
            board: Vec::new(),
            bet: Chips::ZERO,
            full_raise: Chips::ZERO,
            aggressor: None,
            to_act: None,
            deadline: 0,
            button: None,
            small_blind: None,
            big_blind: None,
            rotation: None,
            next_hand_at: 0,
            outcome: None,
        }
    }

    pub fn running(&self) -> bool {
        self.street != Street::Over
    }

    pub fn seat_of(&self, player: PlayerId) -> Option<usize> {
        self.seats.iter().position(|seat| seat.player == player)
    }

    /// Enough players have chips for another hand.
    pub fn can_deal(&self) -> bool {
        self.with_chips().count() >= 2
    }

    fn with_chips(&self) -> impl Iterator<Item = usize> {
        (0..self.seats.len()).filter(|&i| self.seats[i].stack > Chips::ZERO && !self.seats[i].left)
    }

    fn others_can_act(&self, seat: usize) -> bool {
        (0..self.seats.len()).any(|i| i != seat && self.seats[i].can_act())
    }

    /// What `seat` would have to add to stay in. When nobody else can act, that is no more
    /// than the others really put in: an all-in blind may be short of the bet.
    pub fn to_call(&self, seat: usize) -> Chips {
        let highest = if self.others_can_act(seat) {
            self.bet
        } else {
            let others = self.seats.iter().enumerate();
            others
                .filter(|&(i, other)| i != seat && other.live())
                .map(|(_, other)| other.bet)
                .max()
                .unwrap_or(Chips::ZERO)
        };
        highest.saturating_sub(self.seats[seat].bet)
    }

    fn needs_action(&self, seat: usize) -> bool {
        let at = &self.seats[seat];
        at.can_act()
            && (self.to_call(seat) > Chips::ZERO
                || at.acted_at.is_none() && self.others_can_act(seat))
    }

    /// Whether `seat` may bet or raise. An all-in below a full raise does not let those who
    /// have acted raise again.
    pub fn may_raise(&self, seat: usize) -> bool {
        let at = &self.seats[seat];
        self.others_can_act(seat)
            && at.stack > self.to_call(seat)
            && at
                .acted_at
                .is_none_or(|then| self.bet.saturating_sub(then) >= self.full_raise)
    }

    /// The smallest and the largest bet or raise of `seat`, as what they then have in front
    /// of them; none if they may not.
    pub fn raise_range(&self, seat: usize) -> Option<(Chips, Chips)> {
        let at = &self.seats[seat];
        let most = at.bet.saturating_add(at.stack);
        let least = self.bet.saturating_add(self.full_raise).min(most);
        self.may_raise(seat).then_some((least, most))
    }

    pub fn stakes(&self) -> Vec<Stake> {
        self.seats
            .iter()
            .map(|seat| Stake {
                amount: seat.put_in,
                live: seat.live(),
            })
            .collect()
    }

    /// A move of the player whose turn it is. Nothing changes if it is refused.
    pub fn play(&mut self, seat: usize, chosen: Move, now: u64) -> Result<(), Refusal> {
        let owed = self.to_call(seat);
        let (stack, in_front) = (self.seats[seat].stack, self.seats[seat].bet);
        match chosen {
            Move::Fold => self.seats[seat].folded = true,
            Move::Check if owed == Chips::ZERO => {}
            Move::Call if owed > Chips::ZERO => self.seats[seat].pay(owed),
            Move::Check | Move::Call => return Err(Refusal::NotAllowed),
            Move::Bet { to } if self.bet == Chips::ZERO => self.raise(seat, to)?,
            Move::Raise { to } if self.bet > Chips::ZERO => self.raise(seat, to)?,
            Move::Bet { .. } | Move::Raise { .. } => return Err(Refusal::NotAllowed),
            Move::AllIn if stack <= owed => self.seats[seat].pay(stack),
            Move::AllIn => self.raise(seat, in_front.saturating_add(stack))?,
        }
        self.seats[seat].acted_at = Some(self.bet);
        self.advance(seat, now);
        Ok(())
    }

    fn raise(&mut self, seat: usize, to: Chips) -> Result<(), Refusal> {
        let Some((least, most)) = self.raise_range(seat) else {
            return Err(Refusal::NotAllowed);
        };
        if to > most {
            return Err(Refusal::NotEnoughChips);
        }
        // `least` is the whole stack when that is below a full raise.
        if to < least || to <= self.bet {
            return Err(Refusal::BetTooSmall);
        }
        let by = to.saturating_sub(self.bet);
        if by >= self.full_raise {
            self.full_raise = by;
        }
        self.bet = to;
        self.aggressor = Some(self.seats[seat].player);
        let added = to.saturating_sub(self.seats[seat].bet);
        self.seats[seat].pay(added);
        Ok(())
    }

    /// Gives the turn to the next one after `from` who has something to decide, or goes on.
    fn advance(&mut self, from: usize, now: u64) {
        if self.seats.iter().filter(|seat| seat.live()).count() <= 1 {
            self.finish(now);
            return;
        }
        let count = self.seats.len();
        let next = (1..=count)
            .map(|step| (from + step) % count)
            .find(|&seat| self.needs_action(seat));
        match next {
            Some(seat) => {
                self.turn += 1;
                self.to_act = Some(seat);
                self.deadline = now.saturating_add(self.options.move_seconds * 1_000);
            }
            None => self.end_street(now),
        }
    }

    fn return_uncalled(&mut self) {
        if let Some((seat, amount)) = pots::uncalled(&self.stakes()) {
            let at = &mut self.seats[seat];
            at.stack = at.stack.saturating_add(amount);
            at.put_in = at.put_in.saturating_sub(amount);
            at.bet = at.bet.saturating_sub(amount);
        }
    }

    /// Deals on. If fewer than two can still bet, the rest of the board comes at once.
    fn end_street(&mut self, now: u64) {
        self.return_uncalled();
        loop {
            for seat in &mut self.seats {
                seat.bet = Chips::ZERO;
                seat.acted_at = None;
            }
            self.bet = Chips::ZERO;
            self.full_raise = Chips(self.options.big_blind);
            let (street, count) = match self.street {
                Street::Preflop => (Street::Flop, 3),
                Street::Flop => (Street::Turn, 1),
                Street::Turn => (Street::River, 1),
                Street::River | Street::Over => return self.finish(now),
            };
            self.street = street;
            // 8 hands and the board take 21 cards, so the deck cannot run out.
            self.board
                .extend(self.deck.deal_many(count).unwrap_or_default());
            if self.seats.iter().filter(|seat| seat.can_act()).count() >= 2 {
                self.aggressor = None;
                let button = self.button.and_then(|player| self.seat_of(player));
                return self.advance(button.unwrap_or(0), now);
            }
        }
    }

    /// Seats from the one after `player` on, once round the table.
    fn round_after(&self, player: Option<PlayerId>) -> impl Iterator<Item = usize> + use<> {
        let count = self.seats.len();
        let first = player
            .and_then(|player| self.seat_of(player))
            .map_or(0, |seat| seat + 1);
        (0..count).map(move |step| (first + step) % count)
    }

    /// Pays out the pots and ends the hand.
    fn finish(&mut self, now: u64) {
        self.return_uncalled();
        let pots = pots::pots(&self.stakes());
        let live: Vec<usize> = self
            .round_after(self.button)
            .filter(|&seat| self.seats[seat].live())
            .collect();
        // Only a showdown compares hands.
        let hands: Vec<Option<(Value, [Card; 5])>> = self
            .seats
            .iter()
            .map(|seat| {
                let hole = seat.hole.filter(|_| seat.live() && live.len() > 1)?;
                hand::best(&[&hole[..], &self.board[..]].concat())
            })
            .collect();
        let shown = self.shown(&pots, &live, &hands);
        let mut won = Vec::new();
        for pot in pots {
            let value = |seat: usize| hands[seat].map(|(value, _)| value);
            let top = pot.seats.iter().map(|&seat| value(seat)).max().flatten();
            // Left of the button first: they get the odd chips.
            let winners: Vec<usize> = live
                .iter()
                .copied()
                .filter(|&seat| pot.seats.contains(&seat) && value(seat) == top)
                .collect();
            let shares = pot.amount.split(&winners);
            for &(seat, amount) in &shares {
                self.seats[seat].stack = self.seats[seat].stack.saturating_add(amount);
            }
            won.push(PotWon {
                amount: pot.amount,
                players: pot.seats.iter().map(|&i| self.seats[i].player).collect(),
                winners: shares
                    .into_iter()
                    .map(|(seat, amount)| Share {
                        player: self.seats[seat].player,
                        amount,
                    })
                    .collect(),
            });
        }
        self.outcome = Some(Outcome { pots: won, shown });
        for seat in &mut self.seats {
            seat.bet = Chips::ZERO;
            seat.put_in = Chips::ZERO;
            seat.acted_at = None;
        }
        self.bet = Chips::ZERO;
        self.street = Street::Over;
        self.to_act = None;
        self.next_hand_at = now.saturating_add(PAUSE_MS);
        while let Some(seat) = self.seats.iter().position(|seat| seat.left) {
            self.remove(seat);
        }
    }

    /// The hands to reveal. With an all-in all of them; else from the last one who bet or
    /// raised on the river (or left of the button) each who can beat or tie what is shown.
    fn shown(
        &self,
        pots: &[pots::Pot],
        live: &[usize],
        hands: &[Option<(Value, [Card; 5])>],
    ) -> Vec<Shown> {
        let all_in = live
            .iter()
            .any(|&seat| self.seats[seat].stack == Chips::ZERO);
        let first = self
            .aggressor
            .and_then(|player| live.iter().position(|&i| self.seats[i].player == player))
            .unwrap_or(0);
        let mut to_beat: Vec<Option<Value>> = vec![None; pots.len()];
        let mut shown = Vec::new();
        for &seat in live.iter().cycle().skip(first).take(live.len()) {
            let (Some((value, best)), Some(cards)) = (hands[seat], self.seats[seat].hole) else {
                continue;
            };
            let in_pots = || (0..pots.len()).filter(|&pot| pots[pot].seats.contains(&seat));
            if all_in || in_pots().any(|pot| to_beat[pot].is_none_or(|other| value >= other)) {
                for pot in in_pots() {
                    to_beat[pot] = to_beat[pot].max(Some(value));
                }
                shown.push(Shown {
                    player: self.seats[seat].player,
                    cards,
                    category: value.category,
                    best,
                });
            }
        }
        shown
    }

    /// Deals a hand if two players have chips.
    pub fn deal(&mut self, ctx: &mut Ctx<'_>) {
        let players: Vec<usize> = self.with_chips().collect();
        let count = players.len();
        if count < 2 {
            return;
        }
        // The big blind moves on by one player, so nobody skips it or pays it twice in a
        // row; small blind and button are the two before it. Heads-up the button is the small
        // blind.
        let big = match self.rotation {
            // The first hand: the first player has the button.
            None => {
                if count == 2 {
                    1
                } else {
                    2
                }
            }
            Some(last) => self
                .round_after(Some(last))
                .find_map(|seat| players.iter().position(|&i| i == seat))
                .unwrap_or(0),
        };
        let small = (big + count - 1) % count;
        let button = if count == 2 {
            small
        } else {
            (small + count - 1) % count
        };
        self.button = Some(self.seats[players[button]].player);
        self.small_blind = Some(self.seats[players[small]].player);
        self.big_blind = Some(self.seats[players[big]].player);
        self.rotation = self.big_blind;

        self.hand += 1;
        self.outcome = None;
        self.board.clear();
        self.deck = Deck::shuffled(1, ctx.pick);
        for seat in &mut self.seats {
            seat.hole = None;
            seat.folded = false;
        }
        for &seat in &players {
            let cards = self.deck.deal_many(2).unwrap_or_default();
            self.seats[seat].hole = <[Card; 2]>::try_from(cards).ok();
        }
        self.street = Street::Preflop;
        self.aggressor = None;
        self.seats[players[small]].pay(Chips(self.options.small_blind));
        self.seats[players[big]].pay(Chips(self.options.big_blind));
        self.bet = Chips(self.options.big_blind);
        self.full_raise = self.bet;
        self.advance(players[big], ctx.now);
    }

    /// Applies the time limits; true if something changed.
    pub fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool {
        match self.to_act {
            Some(seat) if ctx.now >= self.deadline => {
                let chosen = if self.to_call(seat) == Chips::ZERO {
                    Move::Check
                } else {
                    Move::Fold
                };
                self.play(seat, chosen, ctx.now).is_ok()
            }
            None if ctx.now >= self.next_hand_at && self.can_deal() => {
                self.deal(ctx);
                true
            }
            _ => false,
        }
    }

    pub fn join(&mut self, player: PlayerId) -> Result<(), Refusal> {
        if let Some(seat) = self.seat_of(player) {
            // Back before the hand they left was over: their seat and chips are still there.
            return if self.seats[seat].left {
                self.seats[seat].left = false;
                Ok(())
            } else {
                Err(Refusal::AlreadySeated)
            };
        }
        if self.seats.len() >= *GameKind::Poker.players().end() {
            return Err(Refusal::TableFull);
        }
        let stack = self.balances.remove(&player);
        self.seats.push(Seat::new(
            player,
            stack.unwrap_or(Chips(self.options.stack)),
        ));
        Ok(())
    }

    pub fn leave(&mut self, player: PlayerId, now: u64) {
        let Some(seat) = self.seat_of(player).filter(|&i| !self.seats[i].left) else {
            return;
        };
        // Whoever is dealt in stays in their seat until their chips are paid out.
        if self.running() && self.seats[seat].hole.is_some() {
            self.seats[seat].left = true;
            self.seats[seat].folded = true;
            let alone = self.seats.iter().filter(|seat| seat.live()).count() <= 1;
            match self.to_act {
                Some(turn) if alone || turn == seat || !self.needs_action(turn) => {
                    self.advance(turn, now);
                }
                _ => {}
            }
        } else {
            self.remove(seat);
        }
    }

    fn remove(&mut self, seat: usize) {
        let gone = self.seats.remove(seat);
        self.balances.insert(gone.player, gone.stack);
        if self.rotation == Some(gone.player) {
            // The one before them, so that the big blind goes to the one after them.
            let count = self.seats.len();
            self.rotation = (count > 0).then(|| self.seats[(seat + count - 1) % count].player);
        }
        if let Some(turn) = &mut self.to_act
            && *turn > seat
        {
            *turn -= 1;
        }
    }

    pub fn can_rebuy(&self, seat: usize) -> bool {
        let at = &self.seats[seat];
        at.stack == Chips::ZERO && !at.left && !(self.running() && at.hole.is_some())
    }

    pub fn rebuy(&mut self, seat: usize) -> Result<(), Refusal> {
        if !self.can_rebuy(seat) {
            return Err(Refusal::NotAllowed);
        }
        self.seats[seat].stack = Chips(self.options.stack);
        Ok(())
    }
}
