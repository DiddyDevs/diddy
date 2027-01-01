//! The pages of the settings on a phone, one over the other. A page that is left stays until it
//! has slid out ([`Nav`]); what is tapped in the meantime takes its place.

use std::fmt::Debug;

use web_time::Instant;

use crate::phone_model::nav::{Frame, Leaving, Nav};

/// `T` goes with a page, such as where it is scrolled to.
pub struct Stack<P, T> {
    open: Vec<(P, T)>,
    nav: Nav,
    leaving: Option<Leaving>,
}

impl<P, T> Default for Stack<P, T> {
    fn default() -> Self {
        Self {
            open: Vec::new(),
            nav: Nav::default(),
            leaving: None,
        }
    }
}

impl<P: Clone + Debug + PartialEq, T: Default> Stack<P, T> {
    /// Opens the settings on `page`, with nothing under it.
    pub fn start(&mut self, page: P) {
        *self = Self::default();
        self.push(page);
    }

    pub fn push(&mut self, page: P) {
        // The page that slides out is gone for whoever taps on what comes up under it.
        if self.leaves() {
            self.open.pop();
        }
        self.leaving = None;
        self.nav.reopen();
        // The second tap of a quick two.
        if self.top() != Some(&page) {
            self.open.push((page, T::default()));
        }
        self.sync();
    }

    /// Starts to leave the topmost page.
    pub fn back(&mut self, now: Instant) {
        if let Some(leaving) = self.nav.leave(now) {
            self.leaving = Some(leaving);
        }
    }

    /// The topmost page has slid out. Returns it if it was still to be closed.
    pub fn slid_out(&mut self, leaving: Leaving) -> Option<P> {
        if !self.nav.is_over(leaving) {
            return None;
        }
        self.leaving = None;
        let page = self.open.pop().map(|(page, _)| page);
        self.sync();
        page
    }

    fn sync(&mut self) {
        let keys = self.open.iter().map(|(page, _)| format!("{page:?}"));
        self.nav.sync(keys.collect());
    }

    fn leaves(&self) -> bool {
        self.leaving
            .is_some_and(|leaving| self.nav.is_over(leaving))
    }

    pub fn top(&self) -> Option<&P> {
        self.open.last().map(|(page, _)| page)
    }

    /// The page `below` the topmost, and what goes with it.
    pub fn page(&self, below: usize) -> Option<&(P, T)> {
        self.open.iter().rev().nth(below)
    }

    pub fn depth(&self) -> usize {
        self.open.len()
    }

    /// How many pages stay: the one that slides out is gone already.
    #[cfg(any(target_family = "wasm", test))]
    pub fn staying(&self) -> usize {
        self.depth() - usize::from(self.nav.is_leaving())
    }

    /// Closes the page that slides out at once, for a second way back. Returns it.
    #[cfg(any(target_family = "wasm", test))]
    pub fn finish(&mut self) -> Option<P> {
        let leaving = self.leaving?;
        self.slid_out(leaving)
    }

    pub fn swipe(&mut self, progress: f32, now: Instant) {
        self.nav.swipe(progress, now);
    }

    pub fn stay(&mut self, now: Instant) {
        self.nav.stay(now);
    }

    pub fn frame(&mut self, now: Instant, still: bool) -> Frame {
        self.nav.frame(now, still)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_way_back_closes_the_page_that_still_slides_out() {
        let mut stack = Stack::<u8, ()>::default();
        stack.start(1);
        stack.push(2);
        assert_eq!((stack.staying(), stack.finish()), (2, None));
        stack.back(Instant::now());
        assert_eq!(stack.staying(), 1);
        assert_eq!(stack.finish(), Some(2));
        assert_eq!((stack.staying(), stack.depth()), (1, 1));
    }
}
