//! Which hand of five cards is worth more, and the best five of seven.

use std::cmp::Reverse;

use serde::Serialize;

use crate::cards::{Card, Rank};

/// The kinds of hands, worst first. A royal flush is the straight flush with the ace high.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Category {
    HighCard,
    Pair,
    TwoPair,
    ThreeOfAKind,
    Straight,
    Flush,
    FullHouse,
    FourOfAKind,
    StraightFlush,
}

/// What a hand of five cards is worth: the greater value wins, equal values split.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Value {
    pub category: Category,
    /// The ranks in the order in which they decide between two hands of a category.
    ranks: [Rank; 5],
}

/// The value of five cards, and the cards in the order in which they count.
pub(super) fn five(mut cards: [Card; 5]) -> (Value, [Card; 5]) {
    let mut counts = [0_usize; Rank::ALL.len()];
    for card in cards {
        counts[card.rank as usize] += 1;
    }
    let count = |rank: Rank| counts[rank as usize];
    // Pairs and the like first, then by rank; the suit only so that the order is fixed.
    cards.sort_unstable_by_key(|card| Reverse((count(card.rank), card.rank, card.suit)));
    let flush = cards.iter().all(|card| card.suit == cards[0].suit);
    let distinct = cards.iter().all(|card| count(card.rank) == 1);
    // A, 5, 4, 3, 2: the ace counts low and the five is the highest card.
    let wheel = distinct && cards[0].rank == Rank::Ace && cards[1].rank == Rank::Five;
    let straight = wheel || distinct && cards[0].rank as u8 - cards[4].rank as u8 == 4;
    if wheel {
        cards.rotate_left(1);
    }
    let of_first = count(cards[0].rank);
    let category = match (of_first, count(cards[of_first].rank)) {
        _ if straight && flush => Category::StraightFlush,
        (4, _) => Category::FourOfAKind,
        (3, 2) => Category::FullHouse,
        _ if flush => Category::Flush,
        _ if straight => Category::Straight,
        (3, _) => Category::ThreeOfAKind,
        (2, 2) => Category::TwoPair,
        (2, _) => Category::Pair,
        _ => Category::HighCard,
    };
    let ranks = cards.map(|card| card.rank);
    (Value { category, ranks }, cards)
}

/// The best five of `cards`, which may be any number; none if there are fewer than five.
pub(super) fn best(cards: &[Card]) -> Option<(Value, [Card; 5])> {
    let mut best: Option<(Value, [Card; 5])> = None;
    // Every choice of five, as the set bits of a number.
    for chosen in 0..1_u32 << cards.len() {
        if chosen.count_ones() != 5 {
            continue;
        }
        let mut hand = [cards[0]; 5];
        let picked = cards
            .iter()
            .enumerate()
            .filter(|(index, _)| chosen & (1 << index) != 0);
        for (slot, (_, &card)) in hand.iter_mut().zip(picked) {
            *slot = card;
        }
        let found = five(hand);
        if best.is_none_or(|(value, _)| found.0 > value) {
            best = Some(found);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};

    use super::*;
    use crate::cards::{Deck, Suit};

    fn cards(text: &str) -> Vec<Card> {
        text.split_whitespace()
            .map(|card| card.parse().expect(card))
            .collect()
    }

    fn value(text: &str) -> Value {
        best(&cards(text)).expect(text).0
    }

    fn shown(text: &str) -> String {
        let (_, hand) = best(&cards(text)).expect(text);
        hand.map(|card| card.to_string()).join(" ")
    }

    #[test]
    fn every_category() {
        use Category::*;
        for (hand, category) in [
            ("As Ks Qs Js Ts", StraightFlush),
            ("5d 4d 3d 2d Ad", StraightFlush),
            ("9c 9d 9h 9s 2c", FourOfAKind),
            ("Kc Kd Kh 2s 2c", FullHouse),
            ("Ac Tc 7c 4c 2c", Flush),
            ("Ac Kd Qh Js Tc", Straight),
            ("5c 4d 3h 2s Ac", Straight),
            ("7c 7d 7h Ks 2c", ThreeOfAKind),
            ("Jc Jd 4h 4s Ac", TwoPair),
            ("8c 8d Ah Ks 2c", Pair),
            ("Ac Jd 9h 4s 2c", HighCard),
            // Nothing goes round the corner.
            ("Qc Kd Ah 2s 3c", HighCard),
        ] {
            assert_eq!(value(hand).category, category, "{hand}");
        }
    }

    /// Each pair: the first beats the second.
    #[test]
    fn stronger_hands() {
        for (more, less) in [
            // Straights, the wheel lowest.
            ("6c 5d 4h 3s 2c", "5c 4d 3h 2s Ac"),
            ("Ac Kd Qh Js Tc", "Kc Qd Jh Ts 9c"),
            ("6s 5s 4s 3s 2s", "5h 4h 3h 2h Ah"),
            // Four of a kind, then the kicker.
            ("3c 3d 3h 3s 2c", "2d 2h 2s 2c Ah"),
            ("9c 9d 9h 9s Ac", "9c 9d 9h 9s Kc"),
            // Full house: the three count first.
            ("3c 3d 3h 2s 2c", "2c 2d 2h As Ac"),
            ("Kc Kd Kh 3s 3c", "Kc Kd Kh 2s 2c"),
            // Flush and high card: card by card.
            ("Ac Kc 7c 4c 3c", "Ah Kh 7h 4h 2h"),
            ("Ac 2c 3c 4c 6c", "Kh Qh Jh 9h 7h"),
            ("Ac Kd 9h 5s 3c", "Ac Kd 9h 5s 2c"),
            // Three of a kind and its kickers.
            ("7c 7d 7h As 2c", "7c 7d 7h Ks Qc"),
            ("7c 7d 7h As 3c", "7c 7d 7h As 2c"),
            // Two pair: high pair, low pair, kicker.
            ("Ac Ad 2h 2s 3c", "Kc Kd Qh Qs Ac"),
            ("Ac Ad 3h 3s 2c", "Ac Ad 2h 2s Kc"),
            ("Jc Jd 4h 4s Ac", "Jc Jd 4h 4s Kc"),
            // Pair and three kickers.
            ("3c 3d 4h 5s 6c", "2c 2d Ah Ks Qc"),
            ("8c 8d Ah 3s 2c", "8c 8d Kh Qs Jc"),
            ("8c 8d Ah Ks 3c", "8c 8d Ah Ks 2c"),
        ] {
            assert!(value(more) > value(less), "{more} against {less}");
        }
    }

    #[test]
    fn suits_do_not_count() {
        assert_eq!(value("As Ks Qs Js 9s"), value("Ah Kh Qh Jh 9h"));
        assert_eq!(value("8c 8d Ah Ks 2c"), value("8h 8s Ac Kd 2d"));
    }

    #[test]
    fn the_best_five_of_seven() {
        for (seven, five) in [
            ("As Ks Qs Js Ts 9s 8s", "As Ks Qs Js Ts"),
            // The straight flush, not the higher flush or straight.
            ("9h 8h 7h 6h 5h Ah Tc", "9h 8h 7h 6h 5h"),
            // Two sets make a full house with the higher one in front.
            ("4c 4d 4h 9s 9c 9d 2h", "9s 9d 9c 4d 4c"),
            // Three pairs: the best two and the best card left.
            ("Ac Ad 7h 7s 5c 5d Kh", "Ad Ac 7s 7h Kh"),
            ("Ac Ad 7h 7s Kc Kd 2h", "Ad Ac Kd Kc 7h"),
            // Four of a kind takes the best kicker.
            ("6c 6d 6h 6s Ac Kd Kh", "6s 6h 6d 6c Ac"),
            ("Ac Kd 5h 4s 3c 2d 9h", "5h 4s 3c 2d Ac"),
            ("Ac 2d 3h 4s 5c 6d 9h", "6d 5c 4s 3h 2d"),
            ("Ac Tc 8c 6c 4c 2c Kd", "Ac Tc 8c 6c 4c"),
            // Pairs do not break a straight.
            ("9c 9d 8h 7s 6c 6d 5h", "9c 8h 7s 6c 5h"),
        ] {
            assert_eq!(shown(seven), five, "{seven}");
        }
        assert_eq!(best(&cards("Ac Kd Qh Js")), None);
    }

    fn deck() -> Vec<Card> {
        let mut deck = Deck::new(1);
        std::iter::from_fn(|| deck.deal()).collect()
    }

    /// All 2,598,960 hands: each category as often as there are such hands, and as many
    /// different values as there are classes of hands (7,462).
    #[test]
    fn every_hand_of_five() {
        let deck = deck();
        let mut categories = BTreeMap::new();
        let mut values = HashSet::new();
        for a in 0..52 {
            for b in a + 1..52 {
                for c in b + 1..52 {
                    for d in c + 1..52 {
                        for e in d + 1..52 {
                            let (value, _) = five([deck[a], deck[b], deck[c], deck[d], deck[e]]);
                            *categories.entry(value.category).or_insert(0) += 1;
                            values.insert(value);
                        }
                    }
                }
            }
        }
        assert_eq!(
            categories.values().copied().collect::<Vec<u32>>(),
            [
                1_302_540, 1_098_240, 123_552, 54_912, 10_200, 5_108, 3_744, 624, 40
            ]
        );
        assert_eq!(values.len(), 7_462);
        let mut classes = BTreeMap::new();
        for value in values {
            *classes.entry(value.category).or_insert(0) += 1;
        }
        assert_eq!(
            classes.values().copied().collect::<Vec<u32>>(),
            [1_277, 2_860, 858, 858, 10, 1_277, 156, 156, 10]
        );
    }

    /// The category of any number of cards, by counting instead of trying every five.
    fn counted(cards: &[Card]) -> Category {
        let straight = |ranks: &[Rank]| {
            let mut bits = 0_u32;
            for &rank in ranks {
                bits |= 1 << (rank as u8 + 1);
                if rank == Rank::Ace {
                    bits |= 1;
                }
            }
            (0..10).any(|low| bits >> low & 0b11111 == 0b11111)
        };
        let ranks: Vec<_> = cards.iter().map(|card| card.rank).collect();
        let mut counts: Vec<_> = Rank::ALL
            .iter()
            .map(|rank| ranks.iter().filter(|r| *r == rank).count())
            .collect();
        counts.sort_unstable_by(|a, b| b.cmp(a));
        let suited: Vec<Vec<Rank>> = Suit::ALL
            .iter()
            .map(|&suit| {
                let of_suit = cards.iter().filter(|card| card.suit == suit);
                of_suit.map(|card| card.rank).collect()
            })
            .filter(|ranks: &Vec<Rank>| ranks.len() >= 5)
            .collect();
        match (counts[0], counts[1]) {
            _ if suited.iter().any(|ranks| straight(ranks)) => Category::StraightFlush,
            (4, _) => Category::FourOfAKind,
            (3, 2..) => Category::FullHouse,
            _ if !suited.is_empty() => Category::Flush,
            _ if straight(&ranks) => Category::Straight,
            (3, _) => Category::ThreeOfAKind,
            (2, 2) => Category::TwoPair,
            (2, _) => Category::Pair,
            _ => Category::HighCard,
        }
    }

    #[test]
    fn random_hands_of_seven_agree_with_counting() {
        let mut state = 1_u64;
        let mut pick = |n: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((state >> 33) % n as u64) as usize
        };
        let mut deck = deck();
        let mut seen = HashSet::new();
        for _ in 0..100_000 {
            crate::cards::shuffle(&mut deck, &mut pick);
            let seven = &deck[..7];
            let (value, hand) = best(seven).expect("seven cards");
            assert_eq!(value.category, counted(seven), "{seven:?}");
            assert_eq!(five(hand).0, value, "{seven:?}");
            assert!(hand.iter().all(|card| seven.contains(card)));
            assert_eq!(hand.iter().collect::<HashSet<_>>().len(), 5);
            // No other five of them is worth more.
            for skipped in 0..7 {
                let mut six = seven.to_vec();
                six.remove(skipped);
                assert!(best(&six).expect("six cards").0 <= value);
            }
            seen.insert(value.category);
        }
        assert_eq!(seen.len(), 9);
    }
}
