//! The cards of Last Card. They have nothing to do with the French cards of the other games.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Colour {
    Coral,
    Amber,
    Teal,
    Violet,
}

impl Colour {
    pub const ALL: [Self; 4] = [Self::Coral, Self::Amber, Self::Teal, Self::Violet];

    fn letter(self) -> char {
        match self {
            Self::Coral => 'c',
            Self::Amber => 'a',
            Self::Teal => 't',
            Self::Violet => 'v',
        }
    }
}

/// What is on a card of a colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Face {
    /// 0 to 9.
    Number(u8),
    Skip,
    Reverse,
    DrawTwo,
}

impl Face {
    fn letter(self) -> char {
        match self {
            Self::Number(number) => char::from(b'0' + number.min(9)),
            Self::Skip => 's',
            Self::Reverse => 'r',
            Self::DrawTwo => 'd',
        }
    }
}

/// A card. In messages it is the colour's letter and what is on it ("c7", "as", "tr", "vd"),
/// or "w" for a wild card and "w4" for a wild draw four.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Card {
    Coloured(Colour, Face),
    Wild,
    WildDrawFour,
}

impl Card {
    /// None for the wild cards.
    pub fn colour(self) -> Option<Colour> {
        match self {
            Self::Coloured(colour, _) => Some(colour),
            Self::Wild | Self::WildDrawFour => None,
        }
    }

    pub fn is_number(self) -> bool {
        matches!(self, Self::Coloured(_, Face::Number(_)))
    }
}

/// All 108 cards, unshuffled: in each colour one 0 and two of everything else, and four of each
/// wild card.
pub fn deck() -> Vec<Card> {
    let pairs = (1..=9)
        .map(Face::Number)
        .chain([Face::Skip, Face::Reverse, Face::DrawTwo]);
    let mut cards = Vec::with_capacity(108);
    for colour in Colour::ALL {
        cards.push(Card::Coloured(colour, Face::Number(0)));
        for face in pairs.clone() {
            cards.extend([Card::Coloured(colour, face); 2]);
        }
    }
    cards.extend([Card::Wild; 4]);
    cards.extend([Card::WildDrawFour; 4]);
    cards
}

impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Coloured(colour, face) => write!(f, "{}{}", colour.letter(), face.letter()),
            Self::Wild => f.write_str("w"),
            Self::WildDrawFour => f.write_str("w4"),
        }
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
        match text {
            "w" => return Ok(Self::Wild),
            "w4" => return Ok(Self::WildDrawFour),
            _ => {}
        }
        let mut chars = text.chars();
        let (Some(colour), Some(face), None) = (chars.next(), chars.next(), chars.next()) else {
            return Err(NotACard);
        };
        let colour = Colour::ALL.into_iter().find(|c| c.letter() == colour);
        let face = match face {
            's' => Face::Skip,
            'r' => Face::Reverse,
            'd' => Face::DrawTwo,
            digit @ '0'..='9' => Face::Number(digit as u8 - b'0'),
            _ => return Err(NotACard),
        };
        Ok(Self::Coloured(colour.ok_or(NotACard)?, face))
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn the_deck() {
        let mut counts = HashMap::new();
        for card in deck() {
            *counts.entry(card).or_insert(0) += 1;
        }
        assert_eq!(deck().len(), 108);
        assert_eq!(counts.len(), 4 * 13 + 2);
        for colour in Colour::ALL {
            assert_eq!(counts[&Card::Coloured(colour, Face::Number(0))], 1);
            for face in (1..=9).map(Face::Number) {
                assert_eq!(counts[&Card::Coloured(colour, face)], 2);
            }
            for face in [Face::Skip, Face::Reverse, Face::DrawTwo] {
                assert_eq!(counts[&Card::Coloured(colour, face)], 2);
            }
        }
        assert_eq!(counts[&Card::Wild], 4);
        assert_eq!(counts[&Card::WildDrawFour], 4);
    }

    #[test]
    fn wire_form() {
        for (text, card) in [
            ("c0", Card::Coloured(Colour::Coral, Face::Number(0))),
            ("as", Card::Coloured(Colour::Amber, Face::Skip)),
            ("tr", Card::Coloured(Colour::Teal, Face::Reverse)),
            ("vd", Card::Coloured(Colour::Violet, Face::DrawTwo)),
            ("w", Card::Wild),
            ("w4", Card::WildDrawFour),
        ] {
            assert_eq!(card.to_string(), text);
            assert_eq!(text.parse(), Ok(card));
        }
        for card in deck() {
            let json = serde_json::to_string(&card).unwrap();
            assert_eq!(json, format!("\"{card}\""));
            assert_eq!(serde_json::from_str::<Card>(&json).unwrap(), card);
        }
        for junk in [
            "", "c", "c10", "x1", "cx", "C1", "w2", "w44", "ww", " w", "c♠",
        ] {
            assert_eq!(junk.parse::<Card>(), Err(NotACard), "{junk:?}");
        }
        assert!(serde_json::from_str::<Card>("4").is_err());
    }

    #[test]
    fn colour_names_are_stable() {
        for (colour, name) in Colour::ALL
            .into_iter()
            .zip(["coral", "amber", "teal", "violet"])
        {
            assert_eq!(serde_json::to_value(colour).unwrap(), name);
        }
    }
}
