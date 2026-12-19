//! Which frame of a moving picture to show, and for how long.
//!
//! GPUI plays a GIF by asking for a new frame of the whole view at every
//! screen refresh (60 to 144 times a second), whatever the GIF's own pace,
//! and the timeline is one view: every visible GIF re-renders every message
//! on screen at the display's refresh rate. Timeline pictures instead show
//! the frame [`frame_at`] picks and ask for the next render only when that
//! frame is over, usually 10 to 25 times a second.

/// Frame delays at or below this play as [`DEFAULT_DELAY_MS`], as browsers
/// (and so the previous client) do: many GIFs say 0 and mean "the default".
pub const SHORTEST_DELAY_MS: u32 = 10;
pub const DEFAULT_DELAY_MS: u32 = 100;

/// A frame's delay as it is played.
pub fn played_delay(delay_ms: u32) -> u32 {
    if delay_ms <= SHORTEST_DELAY_MS {
        DEFAULT_DELAY_MS
    } else {
        delay_ms
    }
}

/// The frame shown `elapsed_ms` after the animation started, looping, and
/// how many milliseconds it stays. `delays_ms` are the frames' played delays
/// ([`played_delay`]); an empty list shows frame 0 for good.
pub fn frame_at(delays_ms: &[u32], elapsed_ms: u64) -> (usize, u64) {
    let total: u64 = delays_ms.iter().map(|&d| u64::from(d)).sum();
    if total == 0 {
        return (0, u64::MAX);
    }
    let mut into = elapsed_ms % total;
    for (ix, &delay) in delays_ms.iter().enumerate() {
        let delay = u64::from(delay);
        if into < delay {
            return (ix, delay - into);
        }
        into -= delay;
    }
    (0, u64::from(delays_ms[0]))
}

/// The frame of a picture whose frames the file delays by `raw_delays_ms`
/// that shows `elapsed_ms` after a shared start, and how many milliseconds
/// until the next render. A single frame stands still: no next render.
pub fn playing_frame(raw_delays_ms: &[u32], elapsed_ms: u64) -> (usize, Option<u64>) {
    if raw_delays_ms.len() < 2 {
        return (0, None);
    }
    let played: Vec<u32> = raw_delays_ms.iter().map(|&d| played_delay(d)).collect();
    let (ix, wait) = frame_at(&played, elapsed_ms);
    (ix, (wait != u64::MAX).then_some(wait))
}

/// Whether a picture of `frames` frames plays now: a single frame stands
/// still, reduced motion holds it still, and it stands still while its
/// window is not active, so the app in the background does no redraws.
pub fn plays(frames: usize, reduce_motion: bool, window_active: bool) -> bool {
    frames > 1 && !reduce_motion && window_active
}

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
    fn frames_follow_their_own_delays_and_loop() {
        let delays = [100, 50, 200];
        assert_eq!(frame_at(&delays, 0), (0, 100));
        assert_eq!(frame_at(&delays, 99), (0, 1));
        assert_eq!(frame_at(&delays, 100), (1, 50));
        assert_eq!(frame_at(&delays, 149), (1, 1));
        assert_eq!(frame_at(&delays, 150), (2, 200));
        // 350 ms is one loop.
        assert_eq!(frame_at(&delays, 350), (0, 100));
        assert_eq!(frame_at(&delays, 350 * 1000 + 120), (1, 30));
    }

    #[test]
    fn no_delays_stand_still() {
        assert_eq!(frame_at(&[], 5000), (0, u64::MAX));
        assert_eq!(frame_at(&[0, 0], 5000), (0, u64::MAX));
    }

    #[test]
    fn a_frame_asks_for_far_fewer_renders_than_the_screen() {
        // A typical GIF at 20 fps on a 144 Hz screen: one render per frame
        // instead of one per refresh.
        let delays = [played_delay(50); 10];
        let mut renders = 0;
        let mut now = 0u64;
        while now < 1000 {
            let (_, wait) = frame_at(&delays, now);
            now += wait;
            renders += 1;
        }
        assert_eq!(renders, 20);
    }

    #[test]
    fn a_playing_picture_uses_played_delays_and_a_still_one_never_wakes() {
        // 0 ms plays as 100 ms.
        assert_eq!(playing_frame(&[0, 50], 99), (0, Some(1)));
        assert_eq!(playing_frame(&[0, 50], 100), (1, Some(50)));
        assert_eq!(playing_frame(&[0, 50], 150), (0, Some(100)));
        assert_eq!(playing_frame(&[40], 5000), (0, None));
        assert_eq!(playing_frame(&[], 5000), (0, None));
    }

    #[test]
    fn a_picture_stays_still_when_reduced_motion_is_on_or_its_window_is_inactive() {
        assert!(plays(3, false, true));
        assert!(!plays(1, false, true));
        assert!(!plays(0, false, true));
        assert!(!plays(3, true, true));
        assert!(!plays(3, false, false));
    }
}
