//! The rules that need no table: what may be played, what a card does and what it is worth, the
//! options, and who is next.

use serde_json::Value;

use super::card::{Card, Colour, Face};
use crate::game::Refusal;

/// What the host chose when opening the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// The points that win the match; 0 plays round after round.
    pub target: u32,
    /// The time for a move.
    pub seconds: u64,
}

impl Options {
    pub const TARGET_MAX: u32 = 10_000;
    pub const SECONDS: std::ops::RangeInclusive<u64> = 5..=300;
    const SECONDS_DEFAULT: u64 = 30;

    /// Null or an object; what is missing is the default, what belongs to nobody is ignored.
    pub fn read(options: &Value) -> Result<Self, Refusal> {
        if !(options.is_null() || options.is_object()) {
            return Err(Refusal::BadOptions);
        }
        let number = |name, default| match options.get(name) {
            None => Ok(default),
            Some(value) => value.as_u64().ok_or(Refusal::BadOptions),
        };
        let target = u32::try_from(number("target", 0)?)
            .ok()
            .filter(|target| *target <= Self::TARGET_MAX)
            .ok_or(Refusal::BadOptions)?;
        let seconds = number("seconds", Self::SECONDS_DEFAULT)?;
        if !Self::SECONDS.contains(&seconds) {
            return Err(Refusal::BadOptions);
        }
        Ok(Self { target, seconds })
    }
}

/// Whether `card` of `hand` may go on `top`, `colour` being the colour to follow. A wild draw
/// four only goes if the hand has nothing of that colour.
pub fn may_play(card: Card, top: Card, colour: Colour, hand: &[Card]) -> bool {
    match card {
        Card::Wild => true,
        Card::WildDrawFour => hand.iter().all(|held| held.colour() != Some(colour)),
        Card::Coloured(own, face) => {
            own == colour || matches!(top, Card::Coloured(_, other) if other == face)
        }
    }
}

/// What a card does to the game once it is played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The next player's turn.
    Next,
    /// The other way round from now on.
    Reverse,
    /// The next player misses their turn.
    Skip,
    /// The next player draws this many and misses their turn.
    Draw(usize),
}

/// With two players a reverse is a skip. This is the one place for the draw cards: they take
/// effect at once, so they cannot be stacked.
pub fn effect(card: Card, players: usize) -> Effect {
    match card {
        Card::Coloured(_, Face::Skip) => Effect::Skip,
        Card::Coloured(_, Face::Reverse) if players == 2 => Effect::Skip,
        Card::Coloured(_, Face::Reverse) => Effect::Reverse,
        Card::Coloured(_, Face::DrawTwo) => Effect::Draw(2),
        Card::WildDrawFour => Effect::Draw(4),
        Card::Coloured(_, Face::Number(_)) | Card::Wild => Effect::Next,
    }
}

/// What the winner of a round gets for a card another player still holds.
pub fn points(card: Card) -> u32 {
    match card {
        Card::Coloured(_, Face::Number(number)) => number.into(),
        Card::Coloured(_, Face::Skip | Face::Reverse | Face::DrawTwo) => 20,
        Card::Wild | Card::WildDrawFour => 50,
    }
}

/// The place `steps` after `at` among `players` places, `backwards` after a reverse.
pub fn seat_after(at: usize, steps: usize, players: usize, backwards: bool) -> usize {
    let steps = steps % players;
    let steps = if backwards { players - steps } else { steps };
    (at + steps) % players
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn card(text: &str) -> Card {
        text.parse().unwrap()
    }

    fn may(text: &str, top: &str, colour: Colour, hand: &str) -> bool {
        let hand: Vec<_> = hand.split_whitespace().map(card).collect();
        may_play(card(text), card(top), colour, &hand)
    }

    #[test]
    fn colour_number_and_symbol_match() {
        use Colour::{Amber, Coral, Teal};
        assert!(may("c1", "c7", Coral, "c1"));
        assert!(may("a7", "c7", Coral, "a7"));
        assert!(may("as", "cs", Coral, "as"));
        assert!(may("ar", "cr", Coral, "ar"));
        assert!(may("ad", "cd", Coral, "ad"));
        assert!(!may("a1", "c7", Coral, "a1"));
        assert!(!may("as", "cr", Coral, "as"));
        // On a wild card only the named colour counts.
        assert!(may("t1", "w", Teal, "t1"));
        assert!(!may("a1", "w4", Teal, "a1"));
        // A colour that was named stands even if the top card has another one.
        assert!(!may("c1", "c7", Amber, "c1"));
    }

    #[test]
    fn wild_cards() {
        use Colour::Coral;
        assert!(may("w", "c7", Coral, "w c1 c7"));
        assert!(may("w4", "c7", Coral, "w4 a7 w t1"));
        assert!(!may("w4", "c7", Coral, "w4 c1"));
        assert!(!may("w4", "w", Coral, "w4 cd"));
    }

    #[test]
    fn what_the_cards_do() {
        assert_eq!(effect(card("c4"), 3), Effect::Next);
        assert_eq!(effect(card("w"), 3), Effect::Next);
        assert_eq!(effect(card("cs"), 3), Effect::Skip);
        assert_eq!(effect(card("cr"), 3), Effect::Reverse);
        assert_eq!(effect(card("cr"), 2), Effect::Skip);
        assert_eq!(effect(card("cd"), 2), Effect::Draw(2));
        assert_eq!(effect(card("w4"), 8), Effect::Draw(4));
    }

    #[test]
    fn what_the_cards_are_worth() {
        for (text, worth) in [
            ("c0", 0),
            ("a9", 9),
            ("ts", 20),
            ("vr", 20),
            ("cd", 20),
            ("w", 50),
            ("w4", 50),
        ] {
            assert_eq!(points(card(text)), worth, "{text}");
        }
    }

    #[test]
    fn who_is_next() {
        assert_eq!(seat_after(0, 1, 4, false), 1);
        assert_eq!(seat_after(3, 1, 4, false), 0);
        assert_eq!(seat_after(0, 1, 4, true), 3);
        assert_eq!(seat_after(1, 2, 4, true), 3);
        assert_eq!(seat_after(1, 2, 2, false), 1);
        assert_eq!(seat_after(1, 2, 2, true), 1);
    }

    #[test]
    fn options() {
        let read = |options| Options::read(&options);
        let default = Options {
            target: 0,
            seconds: 30,
        };
        assert_eq!(read(json!({})), Ok(default));
        assert_eq!(read(json!(null)), Ok(default));
        assert_eq!(read(json!({ "other": true })), Ok(default));
        assert_eq!(
            read(json!({ "target": 500, "seconds": 5 })),
            Ok(Options {
                target: 500,
                seconds: 5
            })
        );
        assert!(read(json!({ "target": 10_000, "seconds": 300 })).is_ok());
        for bad in [
            json!(7),
            json!([]),
            json!({ "seconds": 4 }),
            json!({ "seconds": 301 }),
            json!({ "seconds": "30" }),
            json!({ "seconds": null }),
            json!({ "target": -1 }),
            json!({ "target": 1.5 }),
            json!({ "target": 10_001 }),
            json!({ "target": u64::MAX }),
        ] {
            assert_eq!(read(bad.clone()), Err(Refusal::BadOptions), "{bad}");
        }
    }
}
