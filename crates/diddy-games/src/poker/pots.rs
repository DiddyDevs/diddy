//! Who put in how much, and what that makes of it: main pot, side pots, uncalled chips.

use std::collections::BTreeSet;

use crate::chips::Chips;

/// What one seat put into the hand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Stake {
    pub amount: Chips,
    /// Still holds cards. What the others put in stays in the pots.
    pub live: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pot {
    pub amount: Chips,
    /// The seats that can win it, by their place in the stakes.
    pub seats: Vec<usize>,
}

/// The pots, the main pot first. Each all-in closes one. What folded players put in beyond
/// every live one goes into the last.
pub(super) fn pots(stakes: &[Stake]) -> Vec<Pot> {
    let levels: BTreeSet<Chips> = stakes
        .iter()
        .filter(|stake| stake.live)
        .map(|stake| stake.amount)
        .collect();
    let in_for = |level: Chips| -> Vec<usize> {
        (0..stakes.len())
            .filter(|&seat| stakes[seat].live && stakes[seat].amount >= level)
            .collect()
    };
    let mut pots: Vec<Pot> = Vec::new();
    let mut below = Chips::ZERO;
    for level in levels {
        let amount: Chips = stakes
            .iter()
            .map(|stake| stake.amount.min(level).saturating_sub(below))
            .sum();
        if amount > Chips::ZERO {
            pots.push(Pot {
                amount,
                seats: in_for(level),
            });
        }
        below = level;
    }
    let dead: Chips = stakes
        .iter()
        .map(|stake| stake.amount.saturating_sub(below))
        .sum();
    if dead > Chips::ZERO {
        match pots.last_mut() {
            Some(pot) => pot.amount = pot.amount.saturating_add(dead),
            None => pots.push(Pot {
                amount: dead,
                seats: in_for(below),
            }),
        }
    }
    pots
}

/// The seat whose chips nobody has matched, and how many of them. Only a live player gets
/// them back: whoever folded or left has given them up.
pub(super) fn uncalled(stakes: &[Stake]) -> Option<(usize, Chips)> {
    let top = (0..stakes.len()).max_by_key(|&seat| stakes[seat].amount)?;
    let next = (0..stakes.len())
        .filter(|&seat| seat != top)
        .map(|seat| stakes[seat].amount)
        .max()
        .unwrap_or(Chips::ZERO);
    let excess = stakes[top].amount.saturating_sub(next);
    (stakes[top].live && excess > Chips::ZERO).then_some((top, excess))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(amount: u64) -> Stake {
        Stake {
            amount: Chips(amount),
            live: true,
        }
    }

    fn folded(amount: u64) -> Stake {
        Stake {
            amount: Chips(amount),
            live: false,
        }
    }

    fn pot(amount: u64, seats: &[usize]) -> Pot {
        Pot {
            amount: Chips(amount),
            seats: seats.to_vec(),
        }
    }

    #[test]
    fn one_pot_when_all_put_in_the_same() {
        assert_eq!(pots(&[live(50), live(50), folded(10)]), [pot(110, &[0, 1])]);
        assert_eq!(pots(&[live(0), live(0)]), []);
    }

    #[test]
    fn a_side_pot_for_each_all_in() {
        assert_eq!(
            pots(&[live(100), live(25), live(100), live(60), folded(40)]),
            [
                pot(125, &[0, 1, 2, 3]),
                pot(120, &[0, 2, 3]),
                pot(80, &[0, 2]),
            ]
        );
    }

    #[test]
    fn what_folded_players_put_in_beyond_the_rest_stays_in() {
        assert_eq!(
            pots(&[folded(500), live(50), live(200)]),
            [pot(150, &[1, 2]), pot(600, &[2])]
        );
        assert_eq!(pots(&[folded(5), folded(10), live(0)]), [pot(15, &[2])]);
    }

    #[test]
    fn uncalled_chips() {
        assert_eq!(uncalled(&[live(100), live(30)]), Some((0, Chips(70))));
        assert_eq!(
            uncalled(&[folded(20), live(30), live(100)]),
            Some((2, Chips(70)))
        );
        assert_eq!(uncalled(&[live(100), live(100), live(30)]), None);
        // Somebody who left gets nothing back.
        assert_eq!(uncalled(&[folded(100), live(30)]), None);
        assert_eq!(uncalled(&[]), None);
    }
}
