//! The part of a long sound that is kept: the rules of [`crate::PcmFeed`] for which pieces are held,
//! where the decoder works and what the player finds. Pure (no threads, locks or IO), so they are
//! tested here and checked in every order by `window/spec.rs`.
//!
//! Positions are indices into the interleaved samples of all channels. The window is one run of
//! pieces around the position that plays. The decoder decodes ahead of it, and after a jump
//! outside of it from the new position on.

use std::sync::Arc;

/// What the decoder does next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Job {
    /// Nothing: the window is full, or the sound is over where the playing is.
    Wait,
    /// Decode from here on.
    Decode(usize),
}

/// What the player finds at a position.
#[derive(Clone, Debug)]
pub(crate) enum Look {
    /// The piece holding it, with where the piece starts.
    Piece(usize, Arc<[i16]>),
    /// Not decoded (yet).
    NotYet,
    /// The sound is over before it.
    Over,
}

#[derive(Clone, Debug)]
pub(crate) struct Window {
    /// The pieces, one after the other from `start` to `end`.
    pieces: Vec<(usize, Arc<[i16]>)>,
    start: usize,
    end: usize,
    /// The window is full from this many samples on, and drops what lies behind the playing.
    pub(crate) capacity: usize,
    /// A position at most this far behind the end of the window is reached by going on.
    pub(crate) near: usize,
    /// Where the playing is, or was sent to.
    wanted: usize,
    /// Where the sound ends, because the file does or the decoding failed.
    ended: Option<usize>,
    channels: usize,
}

impl Window {
    pub(crate) fn new(capacity: usize, near: usize) -> Self {
        Self {
            pieces: Vec::new(),
            start: 0,
            end: 0,
            capacity,
            near,
            wanted: 0,
            ended: None,
            channels: 1,
        }
    }

    pub(crate) fn set_channels(&mut self, channels: usize) {
        self.channels = channels.max(1);
    }

    #[cfg(test)]
    pub(crate) fn start(&self) -> usize {
        self.start
    }

    pub(crate) fn end(&self) -> usize {
        self.end
    }

    pub(crate) fn len(&self) -> usize {
        self.end - self.start
    }

    /// Where the sound ends, if that is known.
    #[cfg(test)]
    pub(crate) fn ended(&self) -> Option<usize> {
        self.ended
    }

    /// The playing is at (or was sent to) `position`, on a frame boundary.
    pub(crate) fn want(&mut self, position: usize) {
        self.wanted = position - position % self.channels;
    }

    /// A position outside of the window that going on will not reach soon.
    fn jumping(&self) -> bool {
        self.wanted < self.start || self.wanted > self.end.saturating_add(self.near)
    }

    /// The window holds enough ahead of the playing.
    pub(crate) fn full(&self) -> bool {
        self.len() >= self.capacity && self.end.saturating_sub(self.wanted) >= self.capacity * 3 / 4
    }

    pub(crate) fn job(&self) -> Job {
        if self.ended.is_some_and(|ended| self.wanted >= ended) {
            return Job::Wait;
        }
        if self.jumping() {
            return Job::Decode(self.wanted);
        }
        if self.ended == Some(self.end) || self.full() {
            return Job::Wait;
        }
        Job::Decode(self.end)
    }

    /// The decoder delivers the piece that starts at `at`. Whether it was taken: the playing may
    /// have moved on since the decoder began, and the piece is no use then.
    pub(crate) fn push(&mut self, at: usize, piece: Arc<[i16]>) -> bool {
        if piece.is_empty() {
            return false;
        }
        let len = piece.len();
        // Going on is only taken while the job still is to go on: a piece that arrives after the
        // playing went back (the window is full again) would let the window grow.
        if at == self.end && self.job() == Job::Decode(at) {
            self.pieces.push((at, piece));
            self.end += len;
            self.drop_behind();
            return true;
        }
        // The answer to a jump replaces the window. Not before: the decoder can wait for bytes
        // that have not arrived, and the sound that is there plays until it is here. The playing
        // goes on while the decoder looks for the place, so the piece may begin a little before it.
        if let Job::Decode(wanted) = self.job()
            && wanted != self.end
            && at <= wanted
            && wanted - at <= self.near
        {
            self.pieces = vec![(at, piece)];
            self.start = at;
            self.end = at + len;
            return true;
        }
        false
    }

    /// Drops what lies wholly behind the playing, while there is more than fits.
    fn drop_behind(&mut self) {
        while self.len() > self.capacity
            && self.pieces.len() > 1
            && self.pieces[0].0 + self.pieces[0].1.len() <= self.wanted
        {
            let (_, piece) = self.pieces.remove(0);
            self.start += piece.len();
        }
    }

    /// The decoder found the end of the sound at `at`: the file ends, or decoding failed there.
    /// Whether that was taken: not when the decoder was elsewhere, for a position that is no
    /// longer wanted.
    pub(crate) fn end_at(&mut self, at: usize) -> bool {
        let jump = match self.job() {
            Job::Decode(wanted) if wanted != self.end => Some(wanted),
            _ => None,
        };
        if at != self.end {
            // After a jump: the sound ends before the place, or the decoder could not get there.
            let answers = jump.is_some_and(|wanted| at <= wanted);
            if !answers || !(at > self.end || at < self.start) {
                return false;
            }
            if at < self.start {
                self.pieces.clear();
                self.start = at;
                self.end = at;
            }
        }
        self.ended = Some(at);
        true
    }

    /// The piece that holds `index`.
    pub(crate) fn find(&self, index: usize) -> Look {
        let before = self.pieces.partition_point(|(start, _)| *start <= index);
        if let Some((start, piece)) = before.checked_sub(1).and_then(|i| self.pieces.get(i))
            && index < start + piece.len()
        {
            return Look::Piece(*start, piece.clone());
        }
        match self.ended {
            Some(ended) if index >= ended => Look::Over,
            _ => Look::NotYet,
        }
    }

    /// Up to where there is sound, as far as the playing is concerned: after a jump nothing
    /// lies ahead of it yet.
    pub(crate) fn decoded_until(&self) -> usize {
        let ended = self.ended.unwrap_or(usize::MAX);
        if self.wanted >= ended {
            ended
        } else if self.wanted < self.start || self.wanted > self.end {
            self.wanted
        } else {
            self.end
        }
    }

    /// Everything from the playing to the end of the sound is there.
    pub(crate) fn finished(&self) -> bool {
        self.ended.is_some_and(|ended| {
            self.wanted >= ended || (self.start <= self.wanted && self.end == ended)
        })
    }

    /// The whole sound is held and the decoder has no more to do.
    pub(crate) fn complete(&self) -> bool {
        self.start == 0 && self.ended == Some(self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(from: usize, to: usize) -> Arc<[i16]> {
        (from..to).map(|i| i as i16).collect()
    }

    /// A window of 8 samples that is near at 4, and a decoder that delivers 2 at a time.
    fn window() -> Window {
        Window::new(8, 4)
    }

    fn deliver(window: &mut Window, from: usize, to: usize) {
        for at in (from..to).step_by(2) {
            assert!(window.push(at, piece(at, (at + 2).min(to))), "at {at}");
        }
    }

    #[test]
    fn the_decoder_starts_at_the_playing() {
        let mut window = window();
        assert_eq!(window.job(), Job::Decode(0));
        window.want(30);
        assert_eq!(window.job(), Job::Decode(30));
        assert!(window.push(30, piece(30, 32)));
        assert_eq!((window.start(), window.end()), (30, 32));
        assert_eq!(window.job(), Job::Decode(32));
    }

    #[test]
    fn a_small_jump_ahead_goes_on_decoding() {
        let mut window = window();
        deliver(&mut window, 0, 4);
        window.want(8);
        assert_eq!(window.job(), Job::Decode(4));
        window.want(9);
        assert_eq!(window.job(), Job::Decode(9));
    }

    #[test]
    fn a_full_window_waits_until_the_playing_comes_close() {
        let mut window = window();
        deliver(&mut window, 0, 8);
        assert!(window.full());
        assert_eq!(window.job(), Job::Wait);
        window.want(2);
        assert_eq!(window.job(), Job::Wait);
        window.want(3);
        assert!(!window.full());
        assert_eq!(window.job(), Job::Decode(8));
    }

    #[test]
    fn what_lies_behind_the_playing_is_dropped_when_there_is_too_much() {
        let mut window = window();
        deliver(&mut window, 0, 8);
        window.want(6);
        assert!(window.push(8, piece(8, 10)));
        // 10 samples held, the first piece lies wholly behind.
        assert_eq!((window.start(), window.end()), (2, 10));
        // Not what the playing still needs.
        assert!(window.push(10, piece(10, 12)));
        assert_eq!((window.start(), window.end()), (4, 12));
        // Full again: a piece that arrives now is not wanted.
        window.want(5);
        assert!(!window.push(12, piece(12, 14)));
        window.want(7);
        assert!(window.push(12, piece(12, 14)));
        assert_eq!((window.start(), window.end()), (6, 14));
        assert!(matches!(window.find(6), Look::Piece(6, _)));
        assert!(matches!(window.find(5), Look::NotYet));
    }

    #[test]
    fn a_file_that_fits_is_kept_whole() {
        let mut window = window();
        deliver(&mut window, 0, 8);
        window.want(7);
        assert!(window.end_at(8));
        assert!(window.complete() && window.finished());
        window.want(8);
        assert!(matches!(window.find(8), Look::Over));
        assert_eq!(window.job(), Job::Wait);
    }

    #[test]
    fn a_jump_replaces_the_window_with_its_first_piece() {
        let mut window = window();
        deliver(&mut window, 0, 6);
        window.want(40);
        assert_eq!(window.job(), Job::Decode(40));
        // Going back meanwhile still finds the old sound.
        window.want(3);
        assert!(matches!(window.find(3), Look::Piece(2, _)));
        window.want(40);
        assert!(window.push(40, piece(40, 41)));
        assert_eq!((window.start(), window.end()), (40, 41));
        assert!(matches!(window.find(3), Look::NotYet));
    }

    #[test]
    fn a_piece_for_a_place_that_is_no_longer_wanted_is_ignored() {
        let mut window = window();
        deliver(&mut window, 0, 6);
        window.want(40);
        window.want(60);
        assert!(!window.push(40, piece(40, 42)));
        // The playing went on while the decoder looked for the place.
        window.want(43);
        assert!(window.push(40, piece(40, 42)));
        assert_eq!((window.start(), window.end()), (40, 42));
        // Back in the window: nothing to answer.
        window.want(41);
        assert!(!window.push(30, piece(30, 32)));
        // A piece that does not join on is no use.
        assert!(!window.push(44, piece(44, 46)));
        assert!(!window.push(40, Arc::from([])));
    }

    #[test]
    fn the_end_is_taken_where_the_decoder_stands() {
        let mut window = window();
        deliver(&mut window, 0, 4);
        assert!(!window.end_at(2));
        assert!(window.end_at(4));
        assert_eq!(window.ended(), Some(4));
        assert!(window.finished());
        window.want(2);
        assert!(window.finished());
        assert_eq!(window.job(), Job::Wait);
    }

    #[test]
    fn a_jump_past_the_end_finds_the_end_of_the_sound() {
        let mut window = window();
        deliver(&mut window, 0, 4);
        window.want(30);
        // Not the place: not taken. The sound ends at 12.
        assert!(!window.end_at(2));
        assert!(window.end_at(12));
        assert_eq!(window.ended(), Some(12));
        assert!(window.finished());
        assert!(matches!(window.find(30), Look::Over));
        assert_eq!(window.job(), Job::Wait);
        assert_eq!(window.decoded_until(), 12);
        // Going back into what is there decodes on to the end.
        window.want(2);
        assert_eq!(window.job(), Job::Decode(4));
        assert!(!window.finished());
    }

    #[test]
    fn a_failure_after_a_jump_back_ends_the_sound_there() {
        let mut window = window();
        deliver(&mut window, 0, 4);
        window.want(20);
        assert!(window.push(20, piece(20, 22)));
        window.want(3);
        assert_eq!(window.job(), Job::Decode(3));
        assert!(window.end_at(3));
        assert_eq!((window.start(), window.end()), (3, 3));
        assert!(matches!(window.find(3), Look::Over));
        assert!(matches!(window.find(20), Look::Over));
    }

    #[test]
    fn what_is_decoded_depends_on_where_the_playing_is() {
        let mut window = window();
        deliver(&mut window, 0, 6);
        assert_eq!(window.decoded_until(), 6);
        window.want(5);
        assert_eq!(window.decoded_until(), 6);
        // After a jump nothing lies ahead.
        window.want(30);
        assert_eq!(window.decoded_until(), 30);
        assert!(window.end_at(12));
        assert_eq!(window.decoded_until(), 12);
        window.want(2);
        assert_eq!(window.decoded_until(), 6);
    }

    #[test]
    fn positions_are_frames() {
        let mut window = window();
        window.set_channels(2);
        window.want(7);
        assert_eq!(window.job(), Job::Decode(6));
    }

    #[test]
    fn nothing_is_finished_before_the_end_is_known() {
        let mut window = window();
        assert!(!window.finished());
        assert!(matches!(window.find(0), Look::NotYet));
        // A failure at the very start: no sound at all.
        assert!(window.end_at(0));
        assert!(window.finished() && window.complete());
        assert!(matches!(window.find(0), Look::Over));
    }
}

#[cfg(test)]
mod spec;
