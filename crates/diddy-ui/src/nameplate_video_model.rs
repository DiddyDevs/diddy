//! Rules of video nameplates (#750) that need no GPUI: which videos may
//! open and play, how many at once, which row shows the picture instead,
//! and when a video that nobody looks at is let go.
//!
//! A room list can show many video nameplates at once and every open one
//! holds an OpenH264 decoder (tens of megabytes of reference frames at 1080p)
//! and its own decoder thread, so only a handful stay open at once, shared by
//! all rows that show the same video.

use std::time::Duration;

use diddy_core::profile_decor::MAX_NAMEPLATE_VIDEO_PIXELS;

/// How often a running video looks for the frame that is due. Every look that
/// finds one redraws the rows' whole list, and frames are [`FRAME_INTERVAL`]
/// apart, so looking twice per frame is enough: several videos then share
/// the same redraws instead of each asking for its own.
pub const TICK: Duration = Duration::from_millis(33);
/// How often the player looks while no video runs, to notice rows that
/// came into view.
pub const IDLE_TICK: Duration = Duration::from_millis(250);
/// Frames closer together than this are decoded but not converted or shown:
/// a row behind a veil does not need 30 or 60 pictures a second.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(66);
/// The largest frame decoded, in pixels. Rows are small; the frame is
/// scaled to cover them.
pub const MAX_FRAME: (u32, u32) = (640, 360);
/// The longest file played: 15 s of video fits within this at any sensible
/// quality, and a nameplate is never worth more than this to download.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_DURATION: Duration = Duration::from_secs(20);
/// Videos decoding at the same time, over all rows.
pub const MAX_RUNNING: usize = 3;
/// Videos opened at the same time, running or paused. Each open 1080p OpenH264
/// decoder holds tens of megabytes of reference frames, so paused decoders are
/// not kept beyond the active budget.
pub const MAX_OPEN: usize = MAX_RUNNING;
/// A video that was not painted for this long is off screen.
pub const SEEN_FOR: Duration = Duration::from_millis(1000);
/// Rows that wait for a free decoder, or that show a still video, are asked
/// to paint this often, which keeps them known as on screen.
pub const RECHECK: Duration = Duration::from_millis(400);
/// A video nobody painted for this long is closed.
pub const CLOSE_AFTER: Duration = Duration::from_secs(5);
/// A video that failed is tried again after this long (the network may
/// have been gone), when a row shows it again.
pub const RETRY_AFTER: Duration = Duration::from_secs(120);

/// Whether anything may move: not with reduced motion, and not while no
/// window of the app is active (like moving pictures).
pub fn motion_allowed(reduce_motion: bool, app_active: bool) -> bool {
    !reduce_motion && app_active
}

/// Whether a row draws the video's frame instead of the poster: only for a
/// video that has a frame, was given a decoder and may move.
pub fn shows_video(playing: bool, has_frame: bool, motion: bool) -> bool {
    playing && has_frame && motion
}

/// Why a file of `bytes` is not played, if it is not.
pub fn too_big(bytes: u64) -> Option<&'static str> {
    (bytes > MAX_BYTES).then_some(diddy_i18n::t!("the video is bigger than 16 MiB"))
}

/// Why a video of this size is not played, if it is not.
pub fn unaffordable(width: u32, height: u32, duration: Duration) -> Option<&'static str> {
    if duration.is_zero() {
        Some(diddy_i18n::t!("the video is empty"))
    } else if duration > MAX_DURATION {
        Some(diddy_i18n::t!("the video is longer than 20 seconds"))
    } else if u64::from(width) * u64::from(height) > MAX_NAMEPLATE_VIDEO_PIXELS {
        Some(diddy_i18n::t!("the video is bigger than 1080p"))
    } else {
        None
    }
}

/// Whether a video painted `seen_ago` before is still on screen.
pub fn on_screen(seen_ago: Duration) -> bool {
    seen_ago < SEEN_FOR
}

/// Whether the rows of a video are due to paint again, `since` their last
/// request, even though it showed no new frame.
pub fn recheck_due(since: Duration) -> bool {
    since >= RECHECK
}

/// How long to wait for the next look.
pub fn next_tick(any_running: bool) -> Duration {
    if any_running { TICK } else { IDLE_TICK }
}

/// Whether a video that failed `ago` is tried again.
pub fn retry_due(ago: Duration) -> bool {
    ago >= RETRY_AFTER
}

/// An opened video, for [`pick_running`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// How long ago a row painted it.
    pub seen_ago: Duration,
    /// It decodes now.
    pub running: bool,
    /// How long ago it was opened.
    pub age: Duration,
}

/// The videos (by index) that decode now, at most `max`: only those on
/// screen, those that already run first so a crowd of rows does not take
/// the decoders from each other every tick, then the longest waiting.
pub fn pick_running(candidates: &[Candidate], max: usize) -> Vec<usize> {
    let mut visible: Vec<usize> = (0..candidates.len())
        .filter(|&ix| on_screen(candidates[ix].seen_ago))
        .collect();
    visible.sort_by_key(|&ix| {
        let candidate = candidates[ix];
        (!candidate.running, std::cmp::Reverse(candidate.age))
    });
    visible.truncate(max);
    visible
}

/// The opened videos (by index into `seen_ago`) to close: all that nobody
/// painted for [`CLOSE_AFTER`], and then the longest unseen until at most
/// `keep` are left. A video on screen is never closed.
pub fn to_close(seen_ago: &[Duration], keep: usize) -> Vec<usize> {
    let mut closing: Vec<usize> = (0..seen_ago.len())
        .filter(|&ix| seen_ago[ix] >= CLOSE_AFTER)
        .collect();
    let left = seen_ago.len() - closing.len();
    if left > keep {
        let mut hidden: Vec<usize> = (0..seen_ago.len())
            .filter(|&ix| !closing.contains(&ix) && !on_screen(seen_ago[ix]))
            .collect();
        hidden.sort_by_key(|&ix| std::cmp::Reverse(seen_ago[ix]));
        closing.extend(hidden.into_iter().take(left - keep));
    }
    closing
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn candidate(seen: u64, running: bool, age: u64) -> Candidate {
        Candidate {
            seen_ago: ms(seen),
            running,
            age: ms(age),
        }
    }

    #[test]
    fn nothing_moves_in_the_background_or_with_reduced_motion() {
        assert!(motion_allowed(false, true));
        assert!(!motion_allowed(true, true));
        assert!(!motion_allowed(false, false));
    }

    #[test]
    fn the_poster_stands_in_for_a_video_that_does_not_play() {
        assert!(shows_video(true, true, true));
        // Waiting for a decoder, or no frame yet (loading, failed).
        assert!(!shows_video(false, true, true));
        assert!(!shows_video(true, false, true));
        // Reduced motion, or the app in the background.
        assert!(!shows_video(true, true, false));
    }

    #[test]
    fn big_or_long_videos_are_not_played() {
        assert_eq!(too_big(MAX_BYTES), None);
        assert!(too_big(MAX_BYTES + 1).is_some());
        assert_eq!(unaffordable(1280, 720, Duration::from_secs(15)), None);
        assert_eq!(unaffordable(1920, 1080, Duration::from_secs(20)), None);
        assert!(unaffordable(3840, 2160, Duration::from_secs(5)).is_some());
        assert!(unaffordable(640, 360, Duration::from_secs(21)).is_some());
        assert!(unaffordable(640, 360, Duration::ZERO).is_some());
    }

    #[test]
    fn a_video_is_on_screen_while_rows_paint_it() {
        assert!(on_screen(ms(0)));
        assert!(on_screen(ms(999)));
        assert!(!on_screen(ms(1000)));
        // A row waiting for a decoder is asked again well within that.
        assert!(RECHECK * 2 < SEEN_FOR);
        assert!(!recheck_due(ms(399)));
        assert!(recheck_due(ms(400)));
    }

    #[test]
    fn the_player_looks_often_only_while_something_runs() {
        assert_eq!(next_tick(true), TICK);
        assert_eq!(next_tick(false), IDLE_TICK);
    }

    #[test]
    fn a_failed_video_is_tried_again_later() {
        assert!(!retry_due(ms(1000)));
        assert!(retry_due(RETRY_AFTER));
    }

    #[test]
    fn only_videos_on_screen_run_and_only_up_to_the_budget() {
        let all = [
            candidate(0, false, 5000),
            candidate(5000, true, 9000), // scrolled away
            candidate(10, false, 100),
            candidate(20, false, 200),
            candidate(30, false, 300),
        ];
        let picked = pick_running(&all, 3);
        // None runs yet: the longest waiting first.
        assert_eq!(picked, [0, 4, 3]);
        assert!(!picked.contains(&1));
        assert_eq!(pick_running(&all, 0), Vec::<usize>::new());
        assert_eq!(pick_running(&[], 3), Vec::<usize>::new());
    }

    #[test]
    fn running_videos_keep_their_decoder() {
        let all = [
            candidate(0, false, 9000), // oldest, but waiting
            candidate(0, true, 100),
            candidate(0, true, 200),
        ];
        // One decoder free: the running ones stay, the oldest of them first.
        assert_eq!(pick_running(&all, 2), [2, 1]);
        // Room for three: the waiting one joins.
        assert_eq!(pick_running(&all, 3), [2, 1, 0]);
    }

    #[test]
    fn unseen_videos_are_closed_by_age_and_by_count() {
        let secs = Duration::from_secs;
        // Nobody painted it for CLOSE_AFTER.
        assert_eq!(
            to_close(&[ms(0), CLOSE_AFTER, CLOSE_AFTER + secs(1)], 8),
            [1, 2]
        );
        assert_eq!(
            to_close(&[ms(0), CLOSE_AFTER - secs(1)], 8),
            Vec::<usize>::new()
        );
        // Over the count: the longest unseen go first, on-screen ones stay.
        let seen = [ms(0), secs(3), ms(0), secs(2), secs(4)];
        assert_eq!(to_close(&seen, 3), [4, 1]);
        assert_eq!(to_close(&seen, 4), [4]);
        // Everything on screen: nothing to close, even over the count.
        assert_eq!(to_close(&[ms(0), ms(1), ms(2)], 1), Vec::<usize>::new());
    }

    #[test]
    fn paused_open_decoders_do_not_exceed_active_budget() {
        assert_eq!(MAX_OPEN, MAX_RUNNING);
        assert!(CLOSE_AFTER <= Duration::from_secs(5));
    }
}
