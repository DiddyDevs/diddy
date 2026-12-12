//! Rules of the inline video player that need no GPUI: the frame size to
//! decode, when the sound was taken over, and the player's labels.

use std::time::Duration;

/// How often the player looks for the frame that is due: often enough for
/// 60 fps videos.
pub const FRAME_TICK: Duration = Duration::from_millis(15);
/// While a video plays without new frames (a still picture), the position
/// on screen still moves this often.
pub const POSITION_REFRESH: Duration = Duration::from_millis(250);
/// Largest frame decoded, in device pixels: a 4K screen in the full-size
/// view gets 1080p frames scaled up rather than a decoder that cannot keep up.
const MAX_DECODE: (u32, u32) = (1920, 1920);
/// Decode sizes are rounded up to this many pixels, so resizing the window
/// does not ask the decoder for a new size on every frame.
const SIZE_STEP: u32 = 64;
/// How far before its end a sound track may stop and still count as having
/// played to the end rather than as taken over by another track.
const END_SLACK: Duration = Duration::from_millis(300);

/// The size to decode frames at for a player painted at `size` device
/// pixels.
pub fn decode_size(size: (f32, f32)) -> (u32, u32) {
    let side = |value: f32, max: u32| -> u32 {
        let value = if value.is_finite() { value.max(1.) } else { 1. };
        let rounded = (value.ceil() as u32).div_ceil(SIZE_STEP) * SIZE_STEP;
        rounded.clamp(SIZE_STEP, max)
    };
    (side(size.0, MAX_DECODE.0), side(size.1, MAX_DECODE.1))
}

/// The size that serves every player of a video painted in one frame.
pub fn merged_size(seen: Option<(u32, u32)>, size: (u32, u32)) -> (u32, u32) {
    match seen {
        Some((w, h)) => (w.max(size.0), h.max(size.1)),
        None => size,
    }
}

/// Whether a video's sound that stopped at `position` was taken over by
/// another track (a voice message) rather than played to its `length`.
pub fn sound_lost(position: Duration, length: Duration) -> bool {
    position + END_SLACK < length
}

/// "Play" or "Pause" for the play button's tooltip.
pub fn play_label(active: bool, paused: bool) -> &'static str {
    match (active, paused) {
        (true, false) => "Pause",
        _ => "Play",
    }
}

/// How far the arrow keys move a video in the full-size view.
pub const SKIP: Duration = Duration::from_secs(5);

/// The position bar's fraction after skipping `forward` (or back) by
/// [`SKIP`] from `position`, kept within the video.
pub fn skip_fraction(position: Duration, duration: Duration, forward: bool) -> f32 {
    if duration.is_zero() {
        return 0.;
    }
    let target = if forward {
        (position + SKIP).min(duration)
    } else {
        position.saturating_sub(SKIP)
    };
    target.as_secs_f32() / duration.as_secs_f32()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_sizes_round_up_and_stay_bounded() {
        assert_eq!(decode_size((800., 720.)), (832, 768));
        assert_eq!(decode_size((640., 64.)), (640, 64));
        assert_eq!(decode_size((7680., 4320.)), (1920, 1920));
        assert_eq!(decode_size((0., f32::NAN)), (64, 64));
    }

    #[test]
    fn the_biggest_player_wins() {
        assert_eq!(merged_size(None, (64, 128)), (64, 128));
        assert_eq!(merged_size(Some((640, 64)), (64, 128)), (640, 128));
    }

    #[test]
    fn a_sound_stopping_early_was_taken_over() {
        let secs = Duration::from_secs;
        assert!(sound_lost(secs(3), secs(10)));
        assert!(!sound_lost(Duration::from_millis(9800), secs(10)));
        assert!(!sound_lost(secs(12), secs(10)));
    }

    #[test]
    fn the_button_says_what_a_click_does() {
        assert_eq!(play_label(false, false), "Play");
        assert_eq!(play_label(true, false), "Pause");
        assert_eq!(play_label(true, true), "Play");
    }

    #[test]
    fn skipping_stays_within_the_video() {
        let length = Duration::from_secs(20);
        assert_eq!(skip_fraction(Duration::from_secs(10), length, true), 0.75);
        assert_eq!(skip_fraction(Duration::from_secs(10), length, false), 0.25);
        assert_eq!(skip_fraction(Duration::from_secs(18), length, true), 1.);
        assert_eq!(skip_fraction(Duration::from_secs(2), length, false), 0.);
        assert_eq!(skip_fraction(Duration::ZERO, Duration::ZERO, true), 0.);
    }
}
