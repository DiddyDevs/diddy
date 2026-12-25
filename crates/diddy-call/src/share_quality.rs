//! How sharp a screen share is.
//!
//! Text is the content that matters, and it does not survive being shrunk
//! twice: once by the sender before encoding and again by the viewer, who gets
//! as much of the picture as the screen shows (see [`crate::video::picture_size`]).
//! The rules live here as plain functions so they are testable
//! without the media stack.

use std::time::{Duration, Instant};

use matrix_rtc_transport::{PublishOptions, VideoEncodingLimits, VideoSourceConfig};

/// The largest picture a screen share publishes: 1440p on the long edge
/// (2560 px), 1440 px on the short one. Bigger screens (4K, ultrawide) are
/// scaled down to fit before encoding, as a VP8 stream at that bitrate would
/// only smear them.
const SHARE_MAX_LONG_EDGE: u32 = 2560;
const SHARE_MAX_SHORT_EDGE: u32 = 1440;

/// Frames per second of a screen share: text stays readable and the encoder
/// load stays low.
pub const SHARE_FPS: u32 = 15;
/// The same when the user chose "Smooth motion", for videos and games. It costs
/// the encoder about twice the work.
const SMOOTH_SHARE_FPS: u32 = 30;

/// The most a share's top layer may use. The congestion controller still
/// goes lower on a weak link; this only keeps the ceiling above what text and
/// scrolling need at 1440p.
const SHARE_MAX_BITRATE_BPS: u64 = 7_000_000;
/// With twice the frames, which are more alike.
const SMOOTH_SHARE_MAX_BITRATE_BPS: u64 = 10_000_000;

/// Frames per second of a share, `smooth` or not.
pub fn share_fps(smooth: bool) -> u32 {
    if smooth { SMOOTH_SHARE_FPS } else { SHARE_FPS }
}

/// The time between two frames of it.
pub fn share_interval(smooth: bool) -> Duration {
    Duration::from_secs(1) / share_fps(smooth)
}

/// How long to wait for the next capture when the last one was `due` and it is
/// `now`, and when that next one is due. Capturing takes part of the interval;
/// where it takes all of it, a quarter is left for the rest of the computer.
pub fn next_capture(due: Instant, now: Instant, interval: Duration) -> (Duration, Instant) {
    let next = (due + interval).max(now + interval / 4);
    (next - now, next)
}

/// The size a screen share is published as. Frames larger than
/// [`share_frame_size`] allows are scaled to fit; the track itself always
/// announces this box so the encoder's layers do not depend on which screen
/// happens to be shared.
pub fn share_source() -> VideoSourceConfig {
    VideoSourceConfig {
        width: SHARE_MAX_LONG_EDGE,
        height: SHARE_MAX_SHORT_EDGE,
    }
}

/// The encoder caps of a screen share's top layer.
pub fn share_encoding(smooth: bool) -> VideoEncodingLimits {
    VideoEncodingLimits {
        max_bitrate_bps: Some(if smooth {
            SMOOTH_SHARE_MAX_BITRATE_BPS
        } else {
            SHARE_MAX_BITRATE_BPS
        }),
        max_framerate: Some(share_fps(smooth)),
    }
}

/// How a screen share is published: one layer.
///
/// Simulcast would encode the share three times (1440p, 720p and 360p). With
/// libvpx's VP8 at 1440p that is about 160 MiB resident for the encoders, 45 MiB
/// of them for the two smaller layers, and a third of the encoder's CPU, for
/// pictures nobody here asks for: a watcher pins the full-size layer (see
/// `share_watch::share_constraints`), because text is unreadable on the smaller
/// ones.
pub fn share_publish_options(smooth: bool) -> PublishOptions {
    let mut options =
        PublishOptions::screen_share(share_source()).with_video_encoding(share_encoding(smooth));
    options.simulcast = false;
    options
}

/// The size to publish a captured `width` x `height` frame at: unchanged when
/// it fits [`share_source`], otherwise scaled down, aspect ratio kept and both
/// sides even (what I420 chroma wants). Rotated screens use the box turned
/// around. `None` for an empty frame.
pub fn share_frame_size(width: u32, height: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 {
        return None;
    }
    let (long, short) = (width.max(height), width.min(height));
    if long <= SHARE_MAX_LONG_EDGE && short <= SHARE_MAX_SHORT_EDGE {
        return Some((width, height));
    }
    // The scale is the same for both sides; the tighter of the two limits wins.
    let scale = f64::min(
        f64::from(SHARE_MAX_LONG_EDGE) / f64::from(long),
        f64::from(SHARE_MAX_SHORT_EDGE) / f64::from(short),
    );
    let even = |side: u32| (((f64::from(side) * scale / 2.0).round() as u32) * 2).max(2);
    Some((even(width), even(height)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_that_fit_are_published_as_they_are() {
        for size in [
            (1920, 1080),
            (2560, 1440),
            (1366, 768),
            (1920, 1200),
            (801, 601),
        ] {
            assert_eq!(share_frame_size(size.0, size.1), Some(size));
        }
    }

    #[test]
    fn larger_screens_are_scaled_to_fit_with_even_sides() {
        assert_eq!(share_frame_size(3840, 2160), Some((2560, 1440)));
        assert_eq!(share_frame_size(5120, 2880), Some((2560, 1440)));
        // 21:9 ultrawide: the width limit is the tighter one.
        assert_eq!(share_frame_size(3440, 1440), Some((2560, 1072)));
        // 16:10 at 4K: the height limit is the tighter one.
        assert_eq!(share_frame_size(3840, 2400), Some((2304, 1440)));
        for (w, h) in [(3841, 2161), (4097, 1999), (2561, 1441)] {
            let (sw, sh) = share_frame_size(w, h).unwrap();
            assert!(sw % 2 == 0 && sh % 2 == 0, "{sw}x{sh}");
            assert!(sw.max(sh) <= SHARE_MAX_LONG_EDGE && sw.min(sh) <= SHARE_MAX_SHORT_EDGE);
        }
    }

    #[test]
    fn rotated_screens_use_the_box_turned_around() {
        assert_eq!(share_frame_size(1080, 1920), Some((1080, 1920)));
        assert_eq!(share_frame_size(2160, 3840), Some((1440, 2560)));
    }

    #[test]
    fn captures_keep_their_pace_whatever_they_take() {
        let start = Instant::now();
        let interval = share_interval(true);
        let took = Duration::from_millis(10);
        assert_eq!(
            next_capture(start, start + took, interval),
            (interval - took, start + interval)
        );
        // One that took too long: a short rest, and the pace starts anew.
        let late = start + interval * 3;
        assert_eq!(
            next_capture(start, late, interval),
            (interval / 4, late + interval / 4)
        );
    }

    #[test]
    fn an_empty_frame_has_no_size() {
        assert_eq!(share_frame_size(0, 1080), None);
        assert_eq!(share_frame_size(1920, 0), None);
    }

    #[test]
    fn the_published_box_holds_every_frame_size() {
        let source = share_source();
        for (w, h) in [(3840, 2160), (1920, 1080), (3440, 1440)] {
            let (sw, sh) = share_frame_size(w, h).unwrap();
            assert!(sw <= source.width && sh <= source.height);
        }
    }

    #[test]
    fn a_share_is_published_as_a_single_layer() {
        let options = share_publish_options(false);
        assert!(!options.simulcast);
        assert_eq!(
            options.kind,
            matrix_rtc_transport::MediaStreamKind::ScreenShare
        );
        assert_eq!(options.video_encoding, share_encoding(false));
        let source = share_source();
        let video = options.video.expect("a video source");
        assert_eq!((video.width, video.height), (source.width, source.height));
    }

    #[test]
    fn a_share_sets_bitrate_and_frame_rate_explicitly() {
        let limits = share_encoding(false);
        assert_eq!(limits.max_framerate, Some(SHARE_FPS));
        let smooth = share_encoding(true);
        assert_eq!(smooth.max_framerate, Some(30));
        assert!(smooth.max_bitrate_bps > limits.max_bitrate_bps);
        // Above what the SDK picks for 1080p15 (1.5 Mbit/s): text in motion
        // needs room.
        assert!(limits.max_bitrate_bps.unwrap() >= 3_000_000);
    }
}
