//! What changes by itself in a timeline, a moving picture or a playing video, is
//! drawn under the messages, so that a frame of it does not draw them again.
//! What lies under it in its row, and would cover it from there, goes with it.
//! The rows note while they are drawn where these are; this keeps them in the
//! order they are painted.

use std::collections::BTreeMap;

/// What of a row is under the messages, from the bottom to the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Depth {
    /// The colour of a message for us, or of the one jumped to.
    Row,
    /// The colour of the bubble around the picture.
    Bubble,
    /// The colour behind the picture in its box.
    Box,
    Picture,
}

/// What the rows of the last frame noted (`T`).
#[derive(Debug)]
pub struct Beneath<T>(BTreeMap<(usize, Depth), T>);

impl<T> Default for Beneath<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T> Beneath<T> {
    /// All rows are drawn again: what they no longer show is gone.
    pub fn begin_frame(&mut self) {
        self.0.clear();
    }

    /// A row that is put on screen twice in a frame notes the same again.
    pub fn place(&mut self, row: usize, depth: Depth, what: T) {
        self.0.insert((row, depth), what);
    }

    /// In the order they are painted: a row after the other, each from the
    /// bottom to the top, whatever was noted first.
    pub fn painted(&self) -> impl Iterator<Item = &T> {
        self.0.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(beneath: &Beneath<char>) -> String {
        beneath.painted().collect()
    }

    #[test]
    fn what_lies_under_a_picture_is_painted_before_it() {
        let mut beneath = Beneath::default();
        // A picture is noted from inside its bubble, which is inside its row.
        beneath.place(4, Depth::Picture, 'p');
        beneath.place(4, Depth::Box, 'x');
        beneath.place(4, Depth::Row, 'r');
        beneath.place(4, Depth::Bubble, 'b');
        beneath.place(2, Depth::Picture, 'q');
        assert_eq!(painted(&beneath), "qrbxp");
    }

    #[test]
    fn a_row_put_on_screen_twice_is_painted_once() {
        let mut beneath = Beneath::default();
        beneath.place(1, Depth::Picture, 'a');
        beneath.place(1, Depth::Picture, 'b');
        assert_eq!(painted(&beneath), "b");
    }

    #[test]
    fn rows_drawn_again_forget_what_was_there() {
        let mut beneath = Beneath::default();
        beneath.place(1, Depth::Picture, 'a');
        beneath.begin_frame();
        assert_eq!(painted(&beneath), "");
    }
}
