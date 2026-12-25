//! What every game is to the table: actions of players go in, views come out.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::last_card::LastCard;

/// A player of a table. The lobby gives it out and it stays theirs as long as the table is
/// open; it says nothing about where they sit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PlayerId(pub u32);

/// Why something was not done. A code, so that the page words it in the user's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// This game cannot be played yet.
    NotAvailable,
    /// Too few or too many players for this game.
    PlayerCount,
    /// The options of the table make no sense.
    BadOptions,
    /// The action cannot be read.
    BadAction,
    /// Only a player at the table may do this.
    NotSeated,
    AlreadySeated,
    /// This device cannot receive an encrypted hand.
    EncryptionRequired,
    TableFull,
    NotYourTurn,
    /// The rules do not allow this now.
    NotAllowed,
    BetTooSmall,
    BetTooLarge,
    NotEnoughChips,
}

/// What a game gets from outside, so that the same calls always lead to the same game.
pub struct Ctx<'a> {
    /// Milliseconds since the epoch.
    pub now: u64,
    /// A uniform number below `n`, which must not be 0.
    pub pick: &'a mut dyn FnMut(usize) -> usize,
}

/// A running game, as the host's client holds it.
///
/// What is hidden (hands, the deck, the bank's card) must never show in [`Game::public`]; it
/// goes to its owner through [`Game::private`] only. Deadlines appear in the views as
/// milliseconds since the epoch, so that each page counts down by itself.
pub trait Game: Send {
    /// What a player wants to do. `action` comes from another client and may be anything: it
    /// must never panic the game, and a refused action changes nothing.
    fn act(&mut self, player: PlayerId, action: &Value, ctx: &mut Ctx<'_>) -> Result<(), Refusal>;

    /// Applies the time limits that have passed; true if something changed.
    fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool;

    /// Seats a player. One who comes during a round plays from the next one.
    fn join(&mut self, player: PlayerId, ctx: &mut Ctx<'_>) -> Result<(), Refusal>;

    /// A player is gone, possibly in the middle of a round; unknown players are ignored.
    fn leave(&mut self, player: PlayerId, ctx: &mut Ctx<'_>);

    /// What everybody may see, spectators included.
    fn public(&self) -> Value;

    /// What only this player may see, if anything. The engine sends it only when it changed.
    fn private(&self, player: PlayerId) -> Option<Value>;
}

/// The games there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameKind {
    Poker,
    LastCard,
    Blackjack,
    Roulette,
}

impl GameKind {
    pub const ALL: [Self; 4] = [Self::Poker, Self::LastCard, Self::Blackjack, Self::Roulette];

    /// The name in messages between clients: it must not change.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Poker => "poker",
            Self::LastCard => "last_card",
            Self::Blackjack => "blackjack",
            Self::Roulette => "roulette",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.wire_name() == name)
    }

    /// How many players a table may have.
    pub fn players(self) -> RangeInclusive<usize> {
        match self {
            Self::Poker | Self::LastCard => 2..=8,
            Self::Blackjack => 1..=7,
            Self::Roulette => 1..=10,
        }
    }
}

/// Starts a game with the players in the order they sit. `options` is what the host chose
/// when opening the table; each game reads its own.
pub fn create(
    kind: GameKind,
    options: &Value,
    players: &[PlayerId],
    ctx: &mut Ctx<'_>,
) -> Result<Box<dyn Game>, Refusal> {
    if !kind.players().contains(&players.len()) {
        return Err(Refusal::PlayerCount);
    }
    let mut seen = HashSet::new();
    if !players.iter().all(|player| seen.insert(player)) {
        return Err(Refusal::AlreadySeated);
    }
    // The lines between the arms let the games be added side by side without merge conflicts.
    match kind {
        // #831
        GameKind::Poker => Ok(Box::new(crate::poker::Poker::new(options, players, ctx)?)),

        // #832
        GameKind::LastCard => Ok(Box::new(LastCard::new(options, players, ctx)?)),

        // #833
        GameKind::Blackjack => Ok(Box::new(crate::blackjack::Blackjack::new(
            options, players, ctx,
        )?)),

        // #834
        GameKind::Roulette => Ok(Box::new(crate::roulette::Roulette::new(
            options, players, ctx,
        )?)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn create_with(kind: GameKind, players: &[PlayerId]) -> Option<Refusal> {
        let mut pick = |_| 0;
        let mut ctx = Ctx {
            now: 0,
            pick: &mut pick,
        };
        create(kind, &json!({}), players, &mut ctx).err()
    }

    fn players(count: u32) -> Vec<PlayerId> {
        (0..count).map(PlayerId).collect()
    }

    #[test]
    fn create_checks_the_players() {
        for (kind, fewest, most) in [
            (GameKind::Poker, 2, 8),
            (GameKind::LastCard, 2, 8),
            (GameKind::Blackjack, 1, 7),
            (GameKind::Roulette, 1, 10),
        ] {
            assert_eq!(kind.players(), fewest..=most);
            for count in [fewest - 1, most + 1] {
                assert_eq!(
                    create_with(kind, &players(count as u32)),
                    Some(Refusal::PlayerCount)
                );
            }
        }
        assert_eq!(
            create_with(GameKind::Poker, &[PlayerId(1), PlayerId(1)]),
            Some(Refusal::AlreadySeated)
        );
    }

    #[test]
    fn wire_names_are_stable() {
        let names = ["poker", "last_card", "blackjack", "roulette"];
        for (kind, name) in GameKind::ALL.into_iter().zip(names) {
            assert_eq!(kind.wire_name(), name);
            assert_eq!(GameKind::from_wire_name(name), Some(kind));
            assert_eq!(serde_json::to_value(kind).ok(), Some(json!(name)));
        }
        assert_eq!(GameKind::from_wire_name("chess"), None);
        assert_eq!(
            serde_json::to_value(Refusal::NotYourTurn).ok(),
            Some(json!("not_your_turn"))
        );
    }
}
