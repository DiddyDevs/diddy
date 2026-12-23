//! The rules: what lies on the table, when betting closes, what the spin pays.

use std::collections::BTreeMap;

use serde::Serialize;

use super::Options;
use super::layout::Spot;
use crate::chips::Chips;
use crate::game::{Ctx, GameKind, PlayerId, Refusal};

/// How long the wheel spins.
pub(super) const SPIN_MS: u64 = 6_000;
/// How long the result stays before the next bets are taken.
pub(super) const PAUSE_MS: u64 = 6_000;
/// How many different spots a player may have chips on; it keeps the view small.
pub(super) const MAX_SPOTS: usize = 20;
/// How many past numbers are kept.
pub(super) const HISTORY: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Betting,
    Spinning,
    Result,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Bet {
    pub spot: Spot,
    pub amount: Chips,
}

#[derive(Clone, Debug)]
pub(super) struct Seat {
    pub player: PlayerId,
    /// The chips not on the table.
    pub stack: Chips,
    /// While betting and spinning these chips are still in play; in the result they are
    /// already paid for and only shown.
    pub bets: Vec<Bet>,
    /// Done with this round's betting; without bets it means sitting out.
    pub ready: bool,
}

impl Seat {
    fn new(player: PlayerId, stack: Chips) -> Self {
        Self {
            player,
            stack,
            bets: Vec::new(),
            ready: false,
        }
    }

    pub fn staked(&self) -> Chips {
        self.bets.iter().map(|bet| bet.amount).sum()
    }

    /// What `number` gives back: every winning bet itself and its payout.
    fn returns(&self, number: u8) -> Chips {
        self.bets
            .iter()
            .filter(|bet| bet.spot.wins(number))
            .map(|bet| bet.amount.saturating_mul(bet.spot.kind.pays() + 1))
            .sum()
    }
}

/// What a player got out of the last spin.
#[derive(Clone, Copy, Debug, Serialize)]
pub(super) struct Winning {
    pub player: PlayerId,
    /// What they had on the table.
    pub bet: Chips,
    /// What came back, their winning bets included.
    pub won: Chips,
}

#[derive(Clone, Debug)]
pub(super) struct Table {
    pub options: Options,
    /// In the order they sit.
    pub seats: Vec<Seat>,
    /// The stacks of those who left, for when they come back.
    pub balances: BTreeMap<PlayerId, Chips>,
    /// Counts the betting times.
    pub round: u64,
    pub phase: Phase,
    /// When this phase ends.
    pub deadline: u64,
    /// Drawn when betting closes, gone when the next one opens.
    pub number: Option<u8>,
    /// Of the last spin, until betting closes again.
    pub winnings: Vec<Winning>,
    /// The past numbers, the newest last.
    pub history: Vec<u8>,
}

impl Table {
    /// Seats the players and opens the first betting.
    pub fn new(options: Options, players: &[PlayerId], now: u64) -> Self {
        let mut table = Self {
            options,
            seats: players
                .iter()
                .map(|&player| Seat::new(player, Chips(options.stack)))
                .collect(),
            balances: BTreeMap::new(),
            round: 0,
            phase: Phase::Result,
            deadline: now,
            number: None,
            winnings: Vec::new(),
            history: Vec::new(),
        };
        table.open(now);
        table
    }

    pub fn seat_of(&self, player: PlayerId) -> Option<usize> {
        self.seats.iter().position(|seat| seat.player == player)
    }

    fn open(&mut self, now: u64) {
        self.round = self.round.saturating_add(1);
        self.phase = Phase::Betting;
        self.deadline = now.saturating_add(self.options.bet_seconds.saturating_mul(1_000));
        self.number = None;
        for seat in &mut self.seats {
            seat.bets.clear();
            seat.ready = false;
        }
    }

    /// Ends the betting: the wheel spins if anything is bet, else there is a new betting time.
    fn close(&mut self, ctx: &mut Ctx<'_>) {
        self.winnings.clear();
        if self.seats.iter().all(|seat| seat.bets.is_empty()) {
            self.open(ctx.now);
            return;
        }
        // `pick` is below 37, so this is a number of the wheel.
        self.number = Some(((ctx.pick)(37) % 37) as u8);
        self.phase = Phase::Spinning;
        self.deadline = ctx.now.saturating_add(SPIN_MS);
    }

    /// Betting ends early once nobody has anything left to decide.
    fn close_if_all_ready(&mut self, ctx: &mut Ctx<'_>) {
        if self.phase == Phase::Betting
            && self.seats.iter().all(|seat| seat.ready)
            && self.seats.iter().any(|seat| !seat.bets.is_empty())
        {
            self.close(ctx);
        }
    }

    /// Pays the winners and keeps the chips on the table for everybody to see.
    fn settle(&mut self, number: u8, now: u64) {
        for seat in &mut self.seats {
            if seat.bets.is_empty() {
                continue;
            }
            let won = seat.returns(number);
            seat.stack = seat.stack.saturating_add(won);
            self.winnings.push(Winning {
                player: seat.player,
                bet: seat.staked(),
                won,
            });
        }
        self.history.push(number);
        if self.history.len() > HISTORY {
            self.history.remove(0);
        }
        self.phase = Phase::Result;
        self.deadline = now.saturating_add(PAUSE_MS);
    }

    /// Puts `amount` on `spot`; nothing changes if it is refused.
    pub fn bet(&mut self, seat: usize, spot: Spot, amount: Chips) -> Result<(), Refusal> {
        let (least, most) = (Chips(self.options.min_chip), Chips(self.options.max_bet));
        let at = &mut self.seats[seat];
        if amount < least {
            return Err(Refusal::BetTooSmall);
        }
        if at.staked().saturating_add(amount) > most {
            return Err(Refusal::BetTooLarge);
        }
        let Some(rest) = at.stack.checked_sub(amount) else {
            return Err(Refusal::NotEnoughChips);
        };
        match at.bets.iter().position(|bet| bet.spot == spot) {
            Some(i) => at.bets[i].amount = at.bets[i].amount.saturating_add(amount),
            None if at.bets.len() < MAX_SPOTS => at.bets.push(Bet { spot, amount }),
            None => return Err(Refusal::NotAllowed),
        }
        at.stack = rest;
        // Whoever changes their bets has not finished.
        at.ready = false;
        Ok(())
    }

    /// Takes all chips of this round back.
    pub fn clear(&mut self, seat: usize) -> Result<(), Refusal> {
        let at = &mut self.seats[seat];
        if at.bets.is_empty() {
            return Err(Refusal::NotAllowed);
        }
        at.stack = at.stack.saturating_add(at.staked());
        at.bets.clear();
        at.ready = false;
        Ok(())
    }

    pub fn ready(&mut self, seat: usize, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if self.seats[seat].ready {
            return Err(Refusal::NotAllowed);
        }
        self.seats[seat].ready = true;
        self.close_if_all_ready(ctx);
        Ok(())
    }

    /// Too few chips to bet and none on the table, while bets are taken.
    pub fn can_rebuy(&self, seat: usize) -> bool {
        let at = &self.seats[seat];
        self.phase == Phase::Betting
            && at.stack < Chips(self.options.min_chip)
            && at.bets.is_empty()
    }

    pub fn rebuy(&mut self, seat: usize) -> Result<(), Refusal> {
        if !self.can_rebuy(seat) {
            return Err(Refusal::NotAllowed);
        }
        self.seats[seat].stack = Chips(self.options.stack);
        self.seats[seat].ready = false;
        Ok(())
    }

    /// Applies the time limits; true if something changed.
    pub fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool {
        if ctx.now < self.deadline {
            return false;
        }
        match self.phase {
            Phase::Betting => self.close(ctx),
            Phase::Spinning => match self.number {
                Some(number) => self.settle(number, ctx.now),
                None => self.open(ctx.now),
            },
            Phase::Result => self.open(ctx.now),
        }
        true
    }

    pub fn join(&mut self, player: PlayerId) -> Result<(), Refusal> {
        if self.seat_of(player).is_some() {
            return Err(Refusal::AlreadySeated);
        }
        if self.seats.len() >= *GameKind::Roulette.players().end() {
            return Err(Refusal::TableFull);
        }
        let stack = self.balances.remove(&player);
        self.seats.push(Seat::new(
            player,
            stack.unwrap_or(Chips(self.options.stack)),
        ));
        Ok(())
    }

    /// Whoever leaves while bets are taken takes theirs along; later they are lost. Either way
    /// the seat is gone at once, and the stack waits for them to come back.
    pub fn leave(&mut self, player: PlayerId, ctx: &mut Ctx<'_>) {
        let Some(seat) = self.seat_of(player) else {
            return;
        };
        let gone = self.seats.remove(seat);
        let undecided = match self.phase {
            Phase::Betting => gone.staked(),
            Phase::Spinning | Phase::Result => Chips::ZERO,
        };
        self.balances
            .insert(player, gone.stack.saturating_add(undecided));
        self.winnings.retain(|winning| winning.player != player);
        self.close_if_all_ready(ctx);
    }
}
