//! Play chips. There is no `+` or `-`: amounts come from other clients, so every sum says what
//! happens at the limits and none can wrap.

use std::fmt;
use std::iter::Sum;

use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Chips(pub u64);

impl Chips {
    pub const ZERO: Self = Self(0);

    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0.checked_sub(other.0).map(Self)
    }

    /// For payouts: `times` the amount.
    pub fn checked_mul(self, times: u64) -> Option<Self> {
        self.0.checked_mul(times).map(Self)
    }

    pub fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    pub fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }

    pub fn saturating_mul(self, times: u64) -> Self {
        Self(self.0.saturating_mul(times))
    }

    /// Equal shares for `winners`; the chips left over go one each to the first of them, so
    /// their order matters. Nobody to share with gives no shares.
    pub fn split<T: Copy>(self, winners: &[T]) -> Vec<(T, Self)> {
        let ways = winners.len() as u64;
        if ways == 0 {
            return Vec::new();
        }
        let (share, odd) = (self.0 / ways, self.0 % ways);
        winners
            .iter()
            .zip(0..)
            .map(|(&winner, place)| (winner, Self(share + u64::from(place < odd))))
            .collect()
    }
}

impl fmt::Display for Chips {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Saturating.
impl Sum for Chips {
    fn sum<I: Iterator<Item = Self>>(amounts: I) -> Self {
        amounts.fold(Self::ZERO, Self::saturating_add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: Chips = Chips(u64::MAX);
    const ONE: Chips = Chips(1);

    #[test]
    fn checked() {
        assert_eq!(Chips(2).checked_add(ONE), Some(Chips(3)));
        assert_eq!(MAX.checked_add(ONE), None);
        assert_eq!(ONE.checked_sub(ONE), Some(Chips::ZERO));
        assert_eq!(Chips::ZERO.checked_sub(ONE), None);
        assert_eq!(Chips(5).checked_mul(36), Some(Chips(180)));
        assert_eq!(MAX.checked_mul(2), None);
    }

    #[test]
    fn saturating() {
        assert_eq!(MAX.saturating_add(ONE), MAX);
        assert_eq!(Chips::ZERO.saturating_sub(ONE), Chips::ZERO);
        assert_eq!(MAX.saturating_mul(2), MAX);
        assert_eq!(Chips(3).saturating_mul(3), Chips(9));
        assert_eq!([MAX, ONE].into_iter().sum::<Chips>(), MAX);
        assert_eq!([ONE, Chips(2)].into_iter().sum::<Chips>(), Chips(3));
    }

    #[test]
    fn split() {
        assert_eq!(
            Chips(11).split(&['a', 'b', 'c']),
            [('a', Chips(4)), ('b', Chips(4)), ('c', Chips(3))]
        );
        assert_eq!(Chips(1).split(&['b', 'a']), [('b', ONE), ('a', Chips(0))]);
        assert!(Chips(5).split::<char>(&[]).is_empty());
    }

    #[test]
    fn split_loses_nothing() {
        for amount in [0, 1, 7, 100, u64::MAX - 1, u64::MAX] {
            for ways in 1..=10 {
                let shares = Chips(amount).split(&vec![(); ways]);
                let total: u128 = shares.iter().map(|(_, c)| u128::from(c.0)).sum();
                assert_eq!(total, u128::from(amount));
                let most = shares.first().map_or(0, |s| s.1.0);
                assert!(shares.iter().all(|s| most - s.1.0 <= 1));
                assert!(shares.is_sorted_by(|a, b| a.1 >= b.1));
            }
        }
    }

    #[test]
    fn a_number_in_messages() {
        assert_eq!(serde_json::to_string(&MAX).ok(), Some(u64::MAX.to_string()));
        assert!(serde_json::from_str::<Chips>("-1").is_err());
        assert!(serde_json::from_str::<Chips>("1.5").is_err());
    }
}
