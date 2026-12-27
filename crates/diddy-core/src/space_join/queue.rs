//! Which room "Join All Rooms" and auto-join try next.
//!
//! A join can take seconds, as the server may have to ask others, so several
//! rooms are joined side by side. How many that may be is up to the server:
//! once it asks to slow down, it goes on one room at a time.
//!
//! Pure; `space_join` sends the requests and waits.

use std::time::Duration;

#[cfg(test)]
mod spec;

/// Joins under way at the same time.
const AT_ONCE: usize = 3;

/// How a try to join a room ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tried {
    Joined,
    Failed,
    /// The server had too many requests and wants to be left alone for so long.
    Limited(Duration),
}

/// A room gets two: it may open up once the sub-space it is restricted to was
/// joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Try {
    First,
    Second,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Waiting(Try),
    /// `alone`: nothing else is tried meanwhile.
    UnderWay {
        which: Try,
        alone: bool,
    },
    Joined,
    Failed,
}

impl Stage {
    fn open(self) -> Option<Try> {
        match self {
            Self::Waiting(which) | Self::UnderWay { which, .. } => Some(which),
            Self::Joined | Self::Failed => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Room {
    is_space: bool,
    stage: Stage,
}

/// The rooms to join, by their place in the list.
#[derive(Clone, Debug)]
pub(super) struct Queue {
    rooms: Vec<Room>,
    /// The server has asked to slow down.
    slow: bool,
}

/// A room to try now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Turn {
    pub(super) index: usize,
    /// Nothing else is tried until this one has ended.
    pub(super) alone: bool,
}

impl Queue {
    /// For each room whether it is a sub-space; those come first.
    pub(super) fn new(rooms: impl IntoIterator<Item = bool>) -> Self {
        let rooms = rooms.into_iter().map(|is_space| Room {
            is_space,
            stage: Stage::Waiting(Try::First),
        });
        Self {
            rooms: rooms.collect(),
            slow: false,
        }
    }

    /// The next room, if one may be tried next to those under way.
    pub(super) fn start_next(&mut self) -> Option<Turn> {
        let which = self
            .rooms
            .iter()
            .filter_map(|room| room.stage.open())
            .min()?;
        let index = self
            .rooms
            .iter()
            .position(|room| room.stage == Stage::Waiting(which))?;
        // A sub-space opens the rooms that come after it, and the sub-spaces.
        let alone = self.slow || self.rooms[index].is_space;
        let under_way: Vec<bool> = self
            .rooms
            .iter()
            .filter_map(|room| match room.stage {
                Stage::UnderWay { alone, .. } => Some(alone),
                _ => None,
            })
            .collect();
        if under_way.contains(&true)
            || (alone && !under_way.is_empty())
            || under_way.len() >= AT_ONCE
        {
            return None;
        }
        self.rooms[index].stage = Stage::UnderWay { which, alone };
        Some(Turn { index, alone })
    }

    /// The try of [`Queue::start_next`] is over.
    pub(super) fn ended(&mut self, index: usize, tried: Tried) {
        let Stage::UnderWay { which, alone } = self.rooms[index].stage else {
            return;
        };
        self.slow |= matches!(tried, Tried::Limited(_));
        self.rooms[index].stage = match (tried, which) {
            (Tried::Joined, _) => Stage::Joined,
            // The others were too many: that says nothing about this room.
            (Tried::Limited(_), _) if !alone => Stage::Waiting(which),
            (_, Try::First) => Stage::Waiting(Try::Second),
            (_, Try::Second) => Stage::Failed,
        };
    }

    /// Whether the user is in the room now; `None` while that is open.
    pub(super) fn result(&self, index: usize) -> Option<bool> {
        match self.rooms[index].stage {
            Stage::Joined => Some(true),
            Stage::Failed => Some(false),
            Stage::Waiting(_) | Stage::UnderWay { .. } => None,
        }
    }

    pub(super) fn is_over(&self) -> bool {
        self.rooms.iter().all(|room| room.stage.open().is_none())
    }
}
