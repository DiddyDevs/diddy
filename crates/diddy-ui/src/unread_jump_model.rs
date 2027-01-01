//! "Jump to Unread" may have to load older pages before the marker is there.
//! This is that wish, and what ends it.

#[cfg(test)]
mod spec;

/// What the timeline does next for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Show this row, the marker.
    Reveal(usize),
    /// Load older messages.
    Load,
    Rest,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UnreadJump {
    wanted: bool,
}

impl UnreadJump {
    pub fn ask(&mut self) {
        self.wanted = true;
    }

    /// The user went elsewhere since: to the newest messages or to another
    /// one, to another room, or marked everything as read.
    pub fn give_up(&mut self) {
        *self = Self::default();
    }

    /// Whether the view may go to a new message by itself, which gives up.
    pub fn lets_follow(self) -> bool {
        !self.wanted
    }

    /// Asked after every page: `marker` is the row of the marker, once loaded.
    pub fn step(&mut self, marker: Option<usize>, has_older: bool) -> Step {
        match (self.wanted, marker) {
            (false, _) => Step::Rest,
            (true, Some(ix)) => {
                self.give_up();
                Step::Reveal(ix)
            }
            (true, None) if has_older => Step::Load,
            (true, None) => {
                self.give_up();
                Step::Rest
            }
        }
    }
}
