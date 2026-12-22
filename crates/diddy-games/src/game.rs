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
        GameKind::Roulette => Err(Refusal::NotAvailable),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const LIMIT_MS: u64 = 10_000;

    /// Shows how the trait is meant: everybody gets a secret number and shows it in time, or
    /// it is shown for them.
    #[derive(Default)]
    struct Secrets {
        /// In the round: player, number, shown.
        round: Vec<(PlayerId, usize, bool)>,
        /// Came during the round, so plays from the next one.
        waiting: Vec<PlayerId>,
        deadline: u64,
    }

    impl Secrets {
        fn deal(&mut self, players: Vec<PlayerId>, ctx: &mut Ctx<'_>) {
            self.round = players
                .into_iter()
                .map(|p| (p, (ctx.pick)(100), false))
                .collect();
            self.deadline = ctx.now + LIMIT_MS;
        }

        fn next_round_if_over(&mut self, ctx: &mut Ctx<'_>) {
            if self.round.iter().all(|(_, _, shown)| *shown) {
                let mut players: Vec<_> = self.round.iter().map(|(p, _, _)| *p).collect();
                players.append(&mut self.waiting);
                self.deal(players, ctx);
            }
        }

        fn seated(&self, player: PlayerId) -> bool {
            self.round.iter().any(|(p, _, _)| *p == player) || self.waiting.contains(&player)
        }
    }

    impl Game for Secrets {
        fn act(
            &mut self,
            player: PlayerId,
            action: &Value,
            ctx: &mut Ctx<'_>,
        ) -> Result<(), Refusal> {
            // Everything is checked before anything changes.
            if action.get("do").and_then(Value::as_str) != Some("show") {
                return Err(Refusal::BadAction);
            }
            let (_, _, shown) = self
                .round
                .iter_mut()
                .find(|(p, _, _)| *p == player)
                .ok_or(Refusal::NotSeated)?;
            if *shown {
                return Err(Refusal::NotAllowed);
            }
            *shown = true;
            self.next_round_if_over(ctx);
            Ok(())
        }

        fn tick(&mut self, ctx: &mut Ctx<'_>) -> bool {
            if self.round.is_empty() || ctx.now < self.deadline {
                return false;
            }
            for (_, _, shown) in &mut self.round {
                *shown = true;
            }
            self.next_round_if_over(ctx);
            true
        }

        fn join(&mut self, player: PlayerId, _ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
            if self.seated(player) {
                return Err(Refusal::AlreadySeated);
            }
            self.waiting.push(player);
            Ok(())
        }

        fn leave(&mut self, player: PlayerId, ctx: &mut Ctx<'_>) {
            self.round.retain(|(p, _, _)| *p != player);
            self.waiting.retain(|p| *p != player);
            self.next_round_if_over(ctx);
        }

        fn public(&self) -> Value {
            let players: Vec<_> = self
                .round
                .iter()
                .map(|(p, n, shown)| json!({ "player": p, "number": shown.then_some(n) }))
                .collect();
            json!({ "players": players, "deadline": self.deadline })
        }

        fn private(&self, player: PlayerId) -> Option<Value> {
            self.round
                .iter()
                .find(|(p, _, _)| *p == player)
                .map(|(_, n, _)| json!({ "number": n }))
        }
    }

    #[test]
    fn a_round_as_the_host_runs_it() {
        let [a, b, c] = [PlayerId(1), PlayerId(2), PlayerId(3)];
        let mut next = 0;
        let mut pick = |n: usize| {
            next += 1;
            next % n
        };
        let mut ctx = Ctx {
            now: 1_000,
            pick: &mut pick,
        };
        let mut secrets = Secrets::default();
        secrets.deal(vec![a, b], &mut ctx);
        let mut game: Box<dyn Game> = Box::new(secrets);

        assert_eq!(game.private(a), Some(json!({ "number": 1 })));
        assert_eq!(game.public()["players"][0]["number"], Value::Null);
        assert_eq!(game.public()["deadline"], 11_000);

        assert_eq!(game.join(c, &mut ctx), Ok(()));
        assert_eq!(game.private(c), None);

        let before = game.public();
        for junk in [json!(null), json!("show"), json!({ "do": 7 })] {
            assert_eq!(game.act(a, &junk, &mut ctx), Err(Refusal::BadAction));
        }
        let show = json!({ "do": "show" });
        assert_eq!(game.act(c, &show, &mut ctx), Err(Refusal::NotSeated));
        assert_eq!(game.public(), before);

        assert_eq!(game.act(a, &show, &mut ctx), Ok(()));
        assert_eq!(game.public()["players"][0]["number"], 1);

        assert!(!game.tick(&mut ctx));
        ctx.now = 11_000;
        assert!(game.tick(&mut ctx));
        assert!(game.private(c).is_some());

        game.leave(c, &mut ctx);
        assert_eq!(game.private(c), None);
    }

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
    fn no_game_is_available_yet() {
        let kind = GameKind::Roulette;
        let fewest = players(*kind.players().start() as u32);
        assert_eq!(create_with(kind, &fewest), Some(Refusal::NotAvailable));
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
