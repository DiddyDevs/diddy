//! What players send and what the table tells about what happened. The module docs of
//! [`super`] describe the JSON.

use serde::{Deserialize, Serialize};

use super::card::{Card, Colour};
use crate::game::PlayerId;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    Play {
        turn: u64,
        card: Card,
        /// For the wild cards, and only for them.
        #[serde(default)]
        colour: Option<Colour>,
        /// "Last card!"
        #[serde(default)]
        call: bool,
    },
    Draw {
        turn: u64,
    },
    Pass {
        turn: u64,
    },
    Call,
    Catch {
        player: PlayerId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Dealt {
        player: PlayerId,
    },
    Played {
        player: PlayerId,
        card: Card,
        colour: Colour,
        /// Who was skipped or had to draw.
        hit: Option<PlayerId>,
        drew: usize,
    },
    Drew {
        player: PlayerId,
    },
    Passed {
        player: PlayerId,
        drew: usize,
        timeout: bool,
    },
    Called {
        player: PlayerId,
    },
    Caught {
        player: PlayerId,
        by: PlayerId,
        drew: usize,
    },
    Left {
        player: PlayerId,
    },
}

/// An event with its number, so that a page shows each one once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Noted {
    pub seq: u64,
    #[serde(flatten)]
    pub event: Event,
}
