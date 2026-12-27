//! A moving picture that is decoded while it plays: the frame shown and the
//! one after it, never all of them. A GIF of 500 × 280 pixels and 80 frames
//! takes 45 MB decoded, twice with the copy on the GPU.
//!
//! The views that draw it move it on ([`Film::play`]): while nobody draws,
//! nothing is decoded, and it goes on from the frame it stopped at.

pub const SHORTEST_DELAY_MS: u32 = 10;
pub const DEFAULT_DELAY_MS: u32 = 100;

/// A frame's delay as it is played, like a browser does.
pub fn played_delay(delay_ms: u32) -> u32 {
    if delay_ms <= SHORTEST_DELAY_MS {
        DEFAULT_DELAY_MS
    } else {
        delay_ms
    }
}

/// Whether moving pictures play now: they stand still with reduced motion,
/// while no window is active, so the app in the background does no redraws, and
/// under a sheet of a phone.
pub fn plays(reduce_motion: bool, window_active: bool, covered: bool) -> bool {
    !reduce_motion && window_active && !covered
}

/// Thirty times a second.
const TOGETHER_MS: u64 = 33;

/// How long a view sleeps whose small picture is due in `wait_ms`, with a frame that lasts
/// `frame_ms`. Each picture has a pace of its own, and every one that turns alone draws the whole
/// view, a list with all its rows: so they turn on a beat that all share. A picture that comes a
/// little late keeps its pace, see [`Film::play`].
pub fn sleep_together(now_ms: u64, wait_ms: u64, frame_ms: u32) -> u64 {
    // One that is faster than the beat would fall behind.
    if u64::from(frame_ms) <= TOGETHER_MS {
        return wait_ms;
    }
    (now_ms + wait_ms).next_multiple_of(TOGETHER_MS) - now_ms
}

#[derive(Clone, Debug)]
pub struct Film<F> {
    /// The frame shown and how long it stays.
    shown: (F, u32),
    since_ms: u64,
    next: Option<(F, u32)>,
    /// The next frame is being decoded.
    asked: bool,
}

/// What follows from drawing a film.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn<F> {
    /// The frame that is no longer shown.
    pub over: Option<F>,
    /// Decode the next frame and hand it to [`Film::arrived`].
    pub ask: bool,
    /// Draw again in this many milliseconds; `None` if the next frame is
    /// late: then draw when it arrives.
    pub wake_ms: Option<u64>,
}

/// The beat nearest to `now_ms`: films of the same pace turn together, so a
/// view with ten moving avatars renders once per frame and not ten times.
fn on_the_beat(now_ms: u64, delay_ms: u32) -> u64 {
    let delay = u64::from(delay_ms.max(1));
    (now_ms + delay / 2) / delay * delay
}

impl<F: Clone> Film<F> {
    pub fn new(frame: F, delay_ms: u32, now_ms: u64) -> Self {
        let delay_ms = played_delay(delay_ms);
        Self {
            shown: (frame, delay_ms),
            since_ms: on_the_beat(now_ms, delay_ms),
            next: None,
            asked: false,
        }
    }

    pub fn shown(&self) -> &F {
        &self.shown.0
    }

    /// How long the frame shown stays.
    pub fn lasts_ms(&self) -> u32 {
        self.shown.1
    }

    fn due_ms(&self) -> u64 {
        self.since_ms + u64::from(self.shown.1)
    }

    /// Shows the next frame if the one shown is over. Several views may draw
    /// one film; it moves on once.
    pub fn play(&mut self, now_ms: u64) -> Turn<F> {
        let due = self.due_ms();
        let mut over = None;
        if now_ms >= due
            && let Some(next) = self.next.take()
        {
            let late = now_ms - due;
            // Keeps its pace over a late draw, but does not hurry after a stop.
            self.since_ms = if late < u64::from(next.1) {
                due
            } else {
                on_the_beat(now_ms, next.1)
            };
            over = Some(std::mem::replace(&mut self.shown, next).0);
        }
        let ask = self.next.is_none() && !self.asked;
        self.asked |= ask;
        let wait = self.due_ms().saturating_sub(now_ms);
        Turn {
            over,
            ask,
            wake_ms: (wait > 0).then_some(wait),
        }
    }

    /// The frame that was asked for. Whether the views that draw the film
    /// were waiting for it.
    pub fn arrived(&mut self, frame: F, delay_ms: u32, now_ms: u64) -> bool {
        self.next = Some((frame, played_delay(delay_ms)));
        self.asked = false;
        now_ms >= self.due_ms()
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_delays_play_at_the_browser_default() {
        assert_eq!(played_delay(0), 100);
        assert_eq!(played_delay(10), 100);
        assert_eq!(played_delay(20), 20);
        assert_eq!(played_delay(70), 70);
    }

    #[test]
    fn pictures_stand_still_with_reduced_motion_or_without_an_active_window() {
        assert!(plays(false, true, false));
        assert!(!plays(true, true, false));
        assert!(!plays(false, false, false));
        assert!(!plays(false, true, true));
    }

    #[test]
    fn a_film_keeps_its_pace_with_one_render_per_frame() {
        // 20 frames a second on any screen: one render per frame instead of
        // one per refresh.
        let mut film = Film::new(0, 50, 0);
        let (mut now, mut renders, mut decoded) = (0, 0, 0);
        while now < 1000 {
            let turn = film.play(now);
            renders += 1;
            if turn.ask {
                decoded += 1;
                assert!(!film.arrived(decoded, 50, now));
            }
            // The timer is a little late every time.
            now += turn.wake_ms.expect("a frame is there") + 1;
        }
        assert_eq!((renders, *film.shown()), (20, 19));
    }

    #[test]
    fn a_late_frame_is_drawn_when_it_arrives() {
        let mut film = Film::new('a', 50, 0);
        assert!(film.play(0).ask);
        let late = film.play(60);
        assert_eq!((late.over, late.ask, late.wake_ms), (None, false, None));
        assert!(film.arrived('b', 50, 70));
        assert_eq!(film.play(70).over, Some('a'));
        assert_eq!(*film.shown(), 'b');
    }

    #[test]
    fn films_of_the_same_pace_turn_together() {
        let due = |started| {
            let mut film = Film::new('a', 50, started);
            started + film.play(started).wake_ms.expect("a frame is there")
        };
        assert_eq!([due(1010), due(1020), due(980)], [1050; 3]);
        // At most half a frame shorter or longer than the file says.
        assert_eq!((due(1024), due(1025)), (1050, 1100));
    }

    #[test]
    fn small_pictures_of_any_pace_share_one_beat() {
        // Three avatars and an emoji in one list, for ten seconds.
        let mut films = [40, 50, 70, 110].map(|delay: u32| (delay, Film::new(0_u32, delay, 0)));
        let (mut now, mut draws) = (0, 0);
        while now < 10_000 {
            let mut sleep = u64::MAX;
            for (delay, film) in &mut films {
                let turn = film.play(now);
                if turn.ask {
                    let next = film.shown() + 1;
                    film.arrived(next, *delay, now);
                }
                let wait = turn.wake_ms.unwrap_or(1);
                sleep = sleep.min(sleep_together(now, wait, film.lasts_ms()));
            }
            draws += 1;
            now += sleep;
        }
        assert!(draws <= 304, "{draws} draws");
        // None of them falls behind.
        for (delay, film) in films {
            let shown = film.shown().abs_diff(10_000 / delay);
            assert!(shown <= 1, "{delay} ms: {} frames", film.shown());
        }
    }

    #[test]
    fn a_picture_faster_than_the_beat_keeps_its_own() {
        assert_eq!(sleep_together(1000, 20, 20), 20);
        assert_eq!(sleep_together(1000, 40, 40), 56);
        assert_eq!(sleep_together(1000, 10, 40), 23);
        assert_eq!(sleep_together(990, 66, 66), 66);
    }

    #[test]
    fn it_goes_on_where_it_stopped() {
        let mut film = Film::new('a', 50, 0);
        film.play(0);
        film.arrived('b', 50, 5);
        // Scrolled away for a minute: no frame is skipped or hurried through.
        let turn = film.play(60_000);
        assert_eq!((turn.over, turn.wake_ms), (Some('a'), Some(50)));
        assert_eq!(*film.shown(), 'b');
    }
}
