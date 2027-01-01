//! Diddy patch: which of the waiting tasks runs next. Upstream hands each task to a timer of the
//! browser, which knows no priorities.
//!
//! The highest priority goes first, and within one the oldest task. A lower one gets a turn after
//! [`PATIENCE`] tasks of higher ones, so that none waits for ever.

use std::collections::VecDeque;

/// How many tasks of higher priorities may overtake a waiting one.
pub const PATIENCE: usize = 8;

/// The priority of a waiting task, highest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    High,
    Medium,
    Low,
}

pub struct TaskQueue<T> {
    /// One queue per [`Level`], indexed by it.
    queues: [VecDeque<T>; 3],
    /// How many tasks of higher levels ran since a level had its turn.
    overtaken: [usize; 3],
}

impl<T> TaskQueue<T> {
    pub const fn new() -> Self {
        Self {
            queues: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
            overtaken: [0; 3],
        }
    }

    pub fn push(&mut self, level: Level, task: T) {
        self.queues[level as usize].push_back(task);
    }

    /// Takes the task that runs now.
    pub fn pop(&mut self) -> Option<T> {
        let highest = self.queues.iter().position(|queue| !queue.is_empty())?;
        // The lowest first: one that has waited long enough goes before the highest. A level that
        // is passed over here is still due and comes next.
        let level = (highest + 1..self.queues.len())
            .rev()
            .find(|&level| self.overtaken[level] >= PATIENCE)
            .unwrap_or(highest);
        self.overtaken[level] = 0;
        for lower in level + 1..self.queues.len() {
            if !self.queues[lower].is_empty() {
                self.overtaken[lower] += 1;
            }
        }
        self.queues[level].pop_front()
    }
}

impl<T> Default for TaskQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}
