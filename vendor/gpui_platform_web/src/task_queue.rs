//! Diddy patch: which task of the page's one thread runs next, and when the
//! browser gets its turn. Free of browser types, so that the rules are tested
//! on the host (`crates/diddy-browser/tests/task_queue.rs`).

use std::collections::VecDeque;
use std::time::Duration;

/// How long a turn starts new tasks before the browser may draw and hand out
/// input: a third of a frame at 60 Hz.
pub const TURN: Duration = Duration::from_millis(5);

/// The priorities that queue. Realtime audio does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    High,
    Medium,
    Low,
}

/// How many tasks each lane starts in a round when all of them have work, in
/// the proportions of `gpui::Priority::weight`.
const SHARES: [u8; 3] = [6, 3, 1];

/// Tasks by lane, and whether a turn to run them is on its way.
#[derive(Debug)]
pub struct TaskQueue<T> {
    lanes: [VecDeque<T>; 3],
    /// What is left of [`SHARES`] in this round.
    left: [u8; 3],
    turn_posted: bool,
}

impl<T> TaskQueue<T> {
    pub const fn new() -> Self {
        Self {
            lanes: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
            left: SHARES,
            turn_posted: false,
        }
    }

    pub fn push(&mut self, lane: Lane, task: T) {
        self.lanes[lane as usize].push_back(task);
    }

    /// Whether the caller has to post a turn: there are tasks and no turn is on
    /// its way. Asked after every push and at the end of every turn.
    pub fn claim_turn(&mut self) -> bool {
        let needed = !self.turn_posted && self.lanes.iter().any(|lane| !lane.is_empty());
        self.turn_posted |= needed;
        needed
    }

    /// The posted turn has come. A push from now on posts the next one, even
    /// while this one runs: should a task never return because it panicked,
    /// the tasks behind it still get their turn.
    pub fn begin_turn(&mut self) {
        self.turn_posted = false;
    }

    /// The next task of a turn that began `elapsed` ago, `None` when the turn is
    /// over. The highest lane goes first until its share is used up, so a busy
    /// one delays the lanes below but never stops them. A lane keeps its order.
    pub fn next_task(&mut self, elapsed: Duration) -> Option<T> {
        if elapsed >= TURN {
            return None;
        }
        if !(0..SHARES.len()).any(|lane| self.ready(lane)) {
            self.left = SHARES;
        }
        let lane = (0..SHARES.len()).find(|&lane| self.ready(lane))?;
        self.left[lane] -= 1;
        self.lanes[lane].pop_front()
    }

    /// Whether the lane has a task and may still start one in this round.
    fn ready(&self, lane: usize) -> bool {
        self.left[lane] > 0 && !self.lanes[lane].is_empty()
    }
}

impl<T> Default for TaskQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}
