//! A hand, from the deal through any splits to settlement.

use crate::{Card, Chips, Ctx, Deck, Rank};
use serde::Serialize;
use serde_json::{Value, json};

pub(super) fn draw(shoe: &mut Deck, ctx: &mut Ctx<'_>) -> Card {
    // Even a quarter shoe can run out with 28 hands taking hits.
    if shoe.is_empty() {
        *shoe = Deck::shuffled(super::DECKS, ctx.pick);
    }
    shoe.deal().expect("nonempty shoe")
}

fn points(card: Card) -> u8 {
    match card.rank {
        Rank::Ace => 1,
        Rank::Ten | Rank::Jack | Rank::Queen | Rank::King => 10,
        rank => rank as u8 + 2,
    }
}

pub(super) fn score(cards: &[Card]) -> (u8, bool) {
    let low: u8 = cards.iter().copied().map(points).sum();
    let soft = low <= 11 && cards.iter().any(|c| c.rank == Rank::Ace);
    (if soft { low + 10 } else { low }, soft)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Move {
    Hit,
    Stand,
    Double,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Settlement {
    pub outcome: &'static str,
    pub payout: Chips,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hand {
    pub cards: Vec<Card>,
    pub bet: Chips,
    pub stood: bool,
    split: bool,
    pub result: Option<Settlement>,
}

impl Hand {
    pub fn new(bet: Chips) -> Self {
        Self {
            cards: vec![],
            bet,
            stood: false,
            split: false,
            result: None,
        }
    }

    pub fn open(&self) -> bool {
        !self.stood && score(&self.cards).0 < 21
    }
    pub fn blackjack(&self) -> bool {
        !self.split && self.cards.len() == 2 && score(&self.cards).0 == 21
    }

    pub fn moves(&self, stack: Chips, count: usize) -> Vec<Move> {
        let mut moves = vec![Move::Hit, Move::Stand];
        if self.cards.len() == 2 && stack >= self.bet {
            moves.push(Move::Double);
            if count < 4 && points(self.cards[0]) == points(self.cards[1]) {
                moves.push(Move::Split);
            }
        }
        moves
    }

    pub fn split(&mut self, shoe: &mut Deck, ctx: &mut Ctx<'_>) -> Self {
        self.split = true;
        self.stood = self.cards[0].rank == Rank::Ace;
        let second = self.cards[1];
        self.cards[1] = draw(shoe, ctx);
        Self {
            cards: vec![second, draw(shoe, ctx)],
            split: true,
            stood: self.stood,
            ..Self::new(self.bet)
        }
    }

    pub fn settle(&mut self, bank: u8, natural: bool, left: bool) -> Settlement {
        self.stood = true;
        let value = score(&self.cards).0;
        let bet = self.bet;
        let (outcome, payout) = if left || value > 21 || natural && !self.blackjack() {
            ("loss", Chips::ZERO)
        } else if self.blackjack() && !natural {
            ("blackjack", Chips(bet.0 * 5 / 2))
        } else if bank > 21 || value > bank {
            ("win", bet.saturating_mul(2))
        } else if value == bank {
            ("draw", bet)
        } else {
            ("loss", Chips::ZERO)
        };
        let result = Settlement { outcome, payout };
        self.result = Some(result);
        result
    }

    pub fn view(&self) -> Value {
        let (value, soft) = score(&self.cards);
        let state = if self.blackjack() {
            "blackjack"
        } else if value > 21 {
            "bust"
        } else if self.open() {
            "open"
        } else {
            "stand"
        };
        json!({"cards":self.cards,"value":value,"soft":soft,"bet":self.bet,"state":state,"result":self.result})
    }
}
