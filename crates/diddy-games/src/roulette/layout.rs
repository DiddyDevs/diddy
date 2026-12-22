//! What can be bet on: the spots of the European layout, the numbers each covers and what it
//! pays. Zero stands above three columns of twelve rows: 1 2 3, 4 5 6 and so on to 34 35 36.

use serde::{Deserialize, Serialize};

/// The highest number of the wheel; with zero there are 37 pockets.
pub(super) const HIGHEST: u8 = 36;

/// The red numbers; zero is green, the others black.
const RED: [u8; 18] = [
    1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Color {
    Green,
    Red,
    Black,
}

pub(super) fn color(number: u8) -> Color {
    if number == 0 {
        Color::Green
    } else if RED.contains(&number) {
        Color::Red
    } else {
        Color::Black
    }
}

/// The kinds of bets. The first five are inside bets and name their numbers; the trios with
/// zero are streets and the first four is a corner, as they pay the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Straight,
    Split,
    Street,
    Corner,
    Line,
    Dozen1,
    Dozen2,
    Dozen3,
    Column1,
    Column2,
    Column3,
    Red,
    Black,
    Even,
    Odd,
    Low,
    High,
}

impl Kind {
    pub fn inside(self) -> bool {
        matches!(
            self,
            Self::Straight | Self::Split | Self::Street | Self::Corner | Self::Line
        )
    }

    /// What a winning chip wins, on top of coming back itself.
    pub fn pays(self) -> u64 {
        match self {
            Self::Straight => 35,
            Self::Split => 17,
            Self::Street => 11,
            Self::Corner => 8,
            Self::Line => 5,
            Self::Dozen1 | Self::Dozen2 | Self::Dozen3 => 2,
            Self::Column1 | Self::Column2 | Self::Column3 => 2,
            Self::Red | Self::Black | Self::Even | Self::Odd | Self::Low | Self::High => 1,
        }
    }

    /// Whether this outside bet covers `number`. Zero is in none of them.
    fn takes(self, number: u8) -> bool {
        if number == 0 || number > HIGHEST {
            return false;
        }
        match self {
            Self::Dozen1 => number <= 12,
            Self::Dozen2 => (13..=24).contains(&number),
            Self::Dozen3 => number >= 25,
            Self::Column1 => number % 3 == 1,
            Self::Column2 => number % 3 == 2,
            Self::Column3 => number.is_multiple_of(3),
            Self::Red => color(number) == Color::Red,
            Self::Black => color(number) == Color::Black,
            Self::Even => number.is_multiple_of(2),
            Self::Odd => !number.is_multiple_of(2),
            Self::Low => number <= 18,
            Self::High => number >= 19,
            Self::Straight | Self::Split | Self::Street | Self::Corner | Self::Line => false,
        }
    }
}

/// Whether these numbers, ascending and on the wheel, lie together as an inside bet of `kind`.
fn on_layout(kind: Kind, numbers: &[u8]) -> bool {
    // The first of its row, and not the last one.
    let starts_a_row = |n: u8| n % 3 == 1;
    let has_a_right_neighbor = |n: u8| !n.is_multiple_of(3);
    match (kind, numbers) {
        (Kind::Straight, [_]) => true,
        (Kind::Split, &[0, b]) => b <= 3,
        (Kind::Split, &[a, b]) => b == a + 3 || (b == a + 1 && has_a_right_neighbor(a)),
        (Kind::Street, [0, 1, 2] | [0, 2, 3]) => true,
        (Kind::Street, &[a, b, c]) => starts_a_row(a) && b == a + 1 && c == a + 2,
        (Kind::Corner, [0, 1, 2, 3]) => true,
        (Kind::Corner, &[a, b, c, d]) => {
            a > 0 && has_a_right_neighbor(a) && b == a + 1 && c == a + 3 && d == a + 4
        }
        (Kind::Line, &[a, _, _, _, _, _]) => {
            starts_a_row(a) && numbers.iter().zip(a..).all(|(&n, want)| n == want)
        }
        _ => false,
    }
}

/// A place a chip can lie on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Spot {
    pub kind: Kind,
    /// Bit `n` is set if `n` is covered.
    covered: u64,
}

impl Spot {
    /// The spot of an action: inside bets name their numbers, in any order; outside bets name
    /// none. None if the layout has no such spot.
    pub fn new(kind: Kind, numbers: &[u8]) -> Option<Self> {
        let covered = if kind.inside() {
            // No inside bet covers more.
            if numbers.len() > 6 || numbers.iter().any(|&n| n > HIGHEST) {
                return None;
            }
            let mut sorted = numbers.to_vec();
            sorted.sort_unstable();
            if sorted.windows(2).any(|pair| pair[0] == pair[1]) || !on_layout(kind, &sorted) {
                return None;
            }
            sorted.iter().fold(0, |mask, &n| mask | 1 << n)
        } else {
            if !numbers.is_empty() {
                return None;
            }
            (1..=HIGHEST)
                .filter(|&n| kind.takes(n))
                .fold(0, |mask, n| mask | 1 << n)
        };
        Some(Self { kind, covered })
    }

    pub fn wins(self, number: u8) -> bool {
        number <= HIGHEST && self.covered & (1 << number) != 0
    }

    /// The numbers of an inside bet, ascending; empty for an outside bet.
    pub fn numbers(self) -> Vec<u8> {
        if !self.kind.inside() {
            return Vec::new();
        }
        (0..=HIGHEST).filter(|&n| self.wins(n)).collect()
    }
}
