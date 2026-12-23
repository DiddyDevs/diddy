//! French playing cards, and dealing them.

use std::collections::VecDeque;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Suit {
    Clubs,
    Diamonds,
    Hearts,
    Spades,
}

impl Suit {
    pub const ALL: [Self; 4] = [Self::Clubs, Self::Diamonds, Self::Hearts, Self::Spades];

    pub fn letter(self) -> char {
        match self {
            Self::Clubs => 'c',
            Self::Diamonds => 'd',
            Self::Hearts => 'h',
            Self::Spades => 's',
        }
    }
}

/// Ordered with the ace high, as in Poker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rank {
    Two,
    Three,
    Four,
    Five,
    Six,
    Seven,
    Eight,
    Nine,
    Ten,
    Jack,
    Queen,
    King,
    Ace,
}

impl Rank {
    pub const ALL: [Self; 13] = [
        Self::Two,
        Self::Three,
        Self::Four,
        Self::Five,
        Self::Six,
        Self::Seven,
        Self::Eight,
        Self::Nine,
        Self::Ten,
        Self::Jack,
        Self::Queen,
        Self::King,
        Self::Ace,
    ];

    pub fn letter(self) -> char {
        match self {
            Self::Two => '2',
            Self::Three => '3',
            Self::Four => '4',
            Self::Five => '5',
            Self::Six => '6',
            Self::Seven => '7',
            Self::Eight => '8',
            Self::Nine => '9',
            Self::Ten => 'T',
            Self::Jack => 'J',
            Self::Queen => 'Q',
            Self::King => 'K',
            Self::Ace => 'A',
        }
    }
}

/// A card. In messages it is two characters, rank then suit: "As", "Td".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Card {
    pub rank: Rank,
    pub suit: Suit,
}

impl Card {
    pub const fn new(rank: Rank, suit: Suit) -> Self {
        Self { rank, suit }
    }
}

impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.rank.letter(), self.suit.letter())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotACard;

impl fmt::Display for NotACard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a card")
    }
}

impl std::error::Error for NotACard {}

impl FromStr for Card {
    type Err = NotACard;

    fn from_str(text: &str) -> Result<Self, NotACard> {
        let mut chars = text.chars();
        let (Some(rank), Some(suit), None) = (chars.next(), chars.next(), chars.next()) else {
            return Err(NotACard);
        };
        let rank = Rank::ALL.into_iter().find(|r| r.letter() == rank);
        let suit = Suit::ALL.into_iter().find(|s| s.letter() == suit);
        Ok(Self::new(rank.ok_or(NotACard)?, suit.ok_or(NotACard)?))
    }
}

impl Serialize for Card {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Card {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Fisher-Yates: every order is equally likely if `pick(n)` is uniform below `n`.
pub fn shuffle<T>(items: &mut [T], pick: &mut dyn FnMut(usize) -> usize) {
    for last in (1..items.len()).rev() {
        items.swap(last, pick(last + 1));
    }
}

/// Cards still to be dealt, the next one first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Deck {
    cards: VecDeque<Card>,
}

impl Deck {
    /// `count` full decks of 52, unshuffled, as a shoe holds them.
    pub fn new(count: usize) -> Self {
        let one = Suit::ALL
            .into_iter()
            .flat_map(|suit| Rank::ALL.into_iter().map(move |rank| Card::new(rank, suit)));
        Self {
            cards: (0..count).flat_map(|_| one.clone()).collect(),
        }
    }

    /// `count` full decks, shuffled together.
    pub fn shuffled(count: usize, pick: &mut dyn FnMut(usize) -> usize) -> Self {
        let mut deck = Self::new(count);
        deck.shuffle(pick);
        deck
    }

    pub fn shuffle(&mut self, pick: &mut dyn FnMut(usize) -> usize) {
        shuffle(self.cards.make_contiguous(), pick);
    }

    /// The next card, or none if the deck is used up.
    pub fn deal(&mut self) -> Option<Card> {
        self.cards.pop_front()
    }

    /// The next `count` cards, or none at all if there are fewer.
    pub fn deal_many(&mut self, count: usize) -> Option<Vec<Card>> {
        (count <= self.cards.len()).then(|| self.cards.drain(..count).collect())
    }

    pub fn len(&self) -> usize {
        self.cards.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }
}

/// A deck in a known order, dealt from the first card on: for tests of the games.
impl FromIterator<Card> for Deck {
    fn from_iter<I: IntoIterator<Item = Card>>(cards: I) -> Self {
        Self {
            cards: cards.into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    fn all(mut deck: Deck) -> Vec<Card> {
        std::iter::from_fn(|| deck.deal()).collect()
    }

    fn card(text: &str) -> Card {
        text.parse().unwrap_or_else(|_| panic!("{text}"))
    }

    #[test]
    fn wire_form() {
        assert_eq!(Card::new(Rank::Ace, Suit::Spades).to_string(), "As");
        assert_eq!(card("Td"), Card::new(Rank::Ten, Suit::Diamonds));
        for card in all(Deck::new(1)) {
            let json = serde_json::to_string(&card).ok();
            assert_eq!(json, Some(format!("\"{card}\"")));
            let back = json.and_then(|json| serde_json::from_str::<Card>(&json).ok());
            assert_eq!(back, Some(card));
        }
        for junk in ["", "A", "As ", "10d", "1s", "as", "AS", "Ax", "A♠"] {
            assert_eq!(junk.parse::<Card>(), Err(NotACard), "{junk:?}");
        }
        assert!(serde_json::from_str::<Card>("12").is_err());
    }

    #[test]
    fn full_and_several_decks() {
        let one = all(Deck::new(1));
        assert_eq!(one.len(), 52);
        assert_eq!(one.iter().collect::<HashSet<_>>().len(), 52);

        let mut counts = HashMap::new();
        for card in all(Deck::new(6)) {
            *counts.entry(card).or_insert(0) += 1;
        }
        assert_eq!(counts.len(), 52);
        assert!(counts.values().all(|&n| n == 6));
        assert!(Deck::new(0).is_empty());
    }

    #[test]
    fn every_order_comes_from_exactly_one_sequence_of_picks() {
        let mut orders = HashSet::new();
        for a in 0..4 {
            for b in 0..3 {
                for c in 0..2 {
                    let mut picks = [(4, a), (3, b), (2, c)].into_iter();
                    let mut items = [0, 1, 2, 3];
                    shuffle(&mut items, &mut |n| {
                        let (expected, pick) = picks.next().unwrap_or_default();
                        assert_eq!(n, expected);
                        pick
                    });
                    assert!(picks.next().is_none());
                    orders.insert(items);
                }
            }
        }
        assert_eq!(orders.len(), 24);
    }

    #[test]
    fn shuffling_keeps_the_cards() {
        let mut seed = 7;
        let shuffled = all(Deck::shuffled(2, &mut |n| {
            seed = (seed * 31 + 17) % 10_007;
            seed % n
        }));
        let sorted = |mut cards: Vec<Card>| {
            cards.sort_by_key(|c| (c.suit, c.rank));
            cards
        };
        assert_ne!(shuffled, all(Deck::new(2)));
        assert_eq!(sorted(shuffled), sorted(all(Deck::new(2))));
    }

    #[test]
    fn shuffling_nothing_or_one_needs_no_pick() {
        shuffle::<u8>(&mut [], &mut |_| panic!("no pick"));
        shuffle(&mut [1], &mut |_| panic!("no pick"));
    }

    #[test]
    fn dealing() {
        let mut deck: Deck = ["As", "Kd", "2c", "3h"].into_iter().map(card).collect();
        assert_eq!(deck.deal(), Some(card("As")));
        assert_eq!(deck.deal_many(2), Some(vec![card("Kd"), card("2c")]));
        assert_eq!(deck.deal_many(2), None);
        assert_eq!(deck.len(), 1);
        assert_eq!(deck.deal(), Some(card("3h")));
        assert_eq!(deck.deal(), None);
        assert_eq!(deck.deal_many(0), Some(Vec::new()));
    }
}
