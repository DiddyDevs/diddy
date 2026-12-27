//! In which order the pictures of messages are downloaded: what is on screen
//! before what is read ahead, and the newest request first. What flew by
//! before its turn came is asked for last, and then nobody wants it any more.

#[cfg(test)]
mod spec;

/// How many downloads are waited for at the same time.
const AT_ONCE: usize = 8;
/// Pictures off screen start only while fewer than this many are: the other
/// places are for what comes on screen meanwhile.
const AHEAD: usize = 4;

/// How much a picture is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wanted {
    /// It has been scrolled past.
    Not,
    /// It comes on screen next.
    Soon,
    /// It is on screen.
    Now,
}

/// The downloads that wait for a place.
#[derive(Clone, Debug)]
pub struct Queue<T> {
    /// The newest last.
    waiting: Vec<T>,
    taken: usize,
    at_once: usize,
    ahead: usize,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            taken: 0,
            at_once: AT_ONCE,
            ahead: AHEAD,
        }
    }
}

impl<T> Queue<T> {
    pub fn ask(&mut self, picture: T) {
        self.waiting.push(picture);
    }

    /// The next one whose turn it is. It has its place until [`Self::give_back`].
    pub fn next(&mut self, wanted: impl FnMut(&T) -> Wanted) -> Option<T> {
        let waiting = self.waiting.iter().map(wanted).enumerate();
        let (at, wanted) = waiting.max_by_key(|(at, wanted)| (*wanted, *at))?;
        let places = if wanted == Wanted::Now {
            self.at_once
        } else {
            self.ahead
        };
        if self.taken >= places {
            return None;
        }
        self.taken += 1;
        Some(self.waiting.remove(at))
    }

    /// A download has ended, or takes so long that the others go on without it.
    pub fn give_back(&mut self) {
        self.taken = self.taken.saturating_sub(1);
    }
}
