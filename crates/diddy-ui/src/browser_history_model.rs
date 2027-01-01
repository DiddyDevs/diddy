//! Back in a browser goes back inside Diddy: the browser's history gets as many entries as Diddy
//! has steps to go back. Kept free of the page, so that every order of taps, presses, answers of
//! the browser and timers can be checked.
//!
//! The browser's entries are numbered by where they lie. One of them stands for Diddy with
//! nothing to go back from: the first, or after a reload the one that was reloaded.

use std::cmp::Ordering;

/// What the browser is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Add an entry with this number after the one it is on.
    Push(usize),
    /// Move through its entries, back if negative. It says when it is there.
    Go(isize),
}

/// What Diddy is asked to do after the browser has moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Back(usize),
    Forward(usize),
    /// Back from the start, into entries from before a reload: this `Go` leads past them.
    Leave(isize),
}

#[derive(Clone, Copy, Debug)]
pub struct History {
    /// The entry that stands for Diddy with nothing to go back from.
    base: usize,
    /// The entry the browser is on.
    at: usize,
    /// How far a `Go` of ours that is under way moves.
    going: Option<isize>,
    /// The depth Diddy is on its way down to, after a press of back.
    closing: Option<usize>,
    /// A press arrived while a `Go` of ours was under way.
    crossed: bool,
}

impl History {
    /// The page starts on the entry `at`: the first, or the one a reload happened on.
    pub fn new(at: usize) -> Self {
        Self {
            base: at,
            at,
            going: None,
            closing: None,
            crossed: false,
        }
    }

    /// Diddy has `depth` steps to go back now.
    pub fn depth(&mut self, depth: usize) -> Vec<Step> {
        if let Some(target) = self.closing {
            // Not put back while Diddy takes it away.
            if depth > target {
                return Vec::new();
            }
            self.closing = None;
        }
        self.reconcile(depth)
    }

    /// The browser has arrived at the entry `index`, by a press or by a `Go` of ours.
    pub fn popped(&mut self, index: usize, depth: usize) -> Option<Move> {
        if let Some(delta) = self.going
            && self.at.checked_add_signed(delta) == Some(index)
        {
            self.at = index;
            self.going = None;
            self.crossed = false;
            return None;
        }
        // A press. A `Go` of ours that is still under way moves on from where it led.
        self.crossed = self.going.is_some();
        self.at = index;
        // Where Diddy is, or on its way to: a second press may come before it is there.
        let from = self.closing.map_or(depth, |target| target.min(depth));
        self.closing = None;
        let Some(to) = index.checked_sub(self.base) else {
            // What was pushed before a reload is nothing to go back to.
            self.base = index;
            self.closing = Some(0);
            return Some(if from == 0 {
                Move::Leave(-(index as isize + 1))
            } else {
                Move::Back(from)
            });
        };
        match to.cmp(&from) {
            Ordering::Less => {
                self.closing = Some(to);
                Some(Move::Back(from - to))
            }
            Ordering::Greater => Some(Move::Forward(to - from)),
            Ordering::Equal => None,
        }
    }

    /// A while after a press: whatever has stayed open gets its entry back.
    pub fn settled(&mut self, depth: usize) -> Vec<Step> {
        self.closing = None;
        // A `Go` that a press crossed and that has still not arrived was dropped by the browser.
        if std::mem::take(&mut self.crossed) {
            self.going = None;
        }
        self.reconcile(depth)
    }

    /// Brings the browser to where Diddy is, unless it is on its way.
    fn reconcile(&mut self, depth: usize) -> Vec<Step> {
        if self.going.is_some() {
            return Vec::new();
        }
        let target = self.base + depth;
        if target < self.at {
            let delta = target as isize - self.at as isize;
            self.going = Some(delta);
            return vec![Step::Go(delta)];
        }
        let pushed = (self.at + 1..=target).map(Step::Push).collect();
        self.at = target;
        pushed
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_gets_an_entry_and_closing_in_diddy_goes_back_by_as_many() {
        let mut history = History::new(0);
        assert_eq!(history.depth(2), [Step::Push(1), Step::Push(2)]);
        assert_eq!(history.depth(2), []);
        assert_eq!(history.depth(0), [Step::Go(-2)]);
        // Nothing more until the browser is there.
        assert_eq!(history.depth(1), []);
        assert_eq!(history.popped(0, 1), None);
        assert_eq!(history.depth(1), [Step::Push(1)]);
    }

    #[test]
    fn what_stays_open_after_a_press_gets_its_entry_back_a_while_later() {
        let mut history = History::new(0);
        history.depth(1);
        assert_eq!(history.popped(0, 1), Some(Move::Back(1)));
        assert_eq!(history.depth(1), []);
        assert_eq!(history.settled(1), [Step::Push(1)]);
    }

    #[test]
    fn a_second_press_counts_from_where_the_first_leads() {
        let mut history = History::new(0);
        history.depth(2);
        assert_eq!(history.popped(1, 2), Some(Move::Back(1)));
        assert_eq!(history.popped(0, 2), Some(Move::Back(1)));
    }

    #[test]
    fn forward_asks_diddy_to_go_forward() {
        let mut history = History::new(0);
        history.depth(1);
        history.popped(0, 1);
        assert_eq!(history.depth(0), []);
        assert_eq!(history.popped(1, 0), Some(Move::Forward(1)));
        assert_eq!(history.depth(1), []);
    }

    #[test]
    fn back_from_the_start_goes_past_what_was_there_before_a_reload() {
        let mut history = History::new(3);
        assert_eq!(history.depth(0), []);
        assert_eq!(history.popped(2, 0), Some(Move::Leave(-3)));
    }

    #[test]
    fn nothing_is_pushed_again_on_the_way_out_of_old_entries() {
        let mut history = History::new(2);
        history.depth(1);
        assert_eq!(history.popped(2, 1), Some(Move::Back(1)));
        // The sheet is still closing.
        assert_eq!(history.popped(1, 1), Some(Move::Leave(-2)));
        assert_eq!(history.depth(1), []);
    }

    #[test]
    fn a_go_the_browser_dropped_for_a_press_is_forgotten() {
        let mut history = History::new(0);
        history.depth(2);
        assert_eq!(history.depth(1), [Step::Go(-1)]);
        assert_eq!(history.popped(0, 1), Some(Move::Back(1)));
        assert_eq!(history.settled(0), []);
        assert_eq!(history.depth(1), [Step::Push(1)]);
    }
}
