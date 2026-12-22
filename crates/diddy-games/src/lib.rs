//! Games played in a call. The client of the host runs the game: the others send it what they
//! want to do and get back what they may see. Everything here is pure and deterministic; time
//! and randomness come in as arguments ([`game::Ctx`]).

pub mod cards;
pub mod chips;
pub mod engine;
pub mod game;
pub mod page;
pub mod plugin;
pub mod protocol;
mod table;
pub mod texts;

// One module per game, declared ahead so that each is written without touching this file.
pub mod blackjack;
pub mod last_card;
pub mod poker;
pub mod roulette;

pub use cards::{Card, Deck, Rank, Suit};
pub use chips::Chips;
pub use game::{Ctx, Game, GameKind, PlayerId, Refusal, create};
