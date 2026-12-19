//! How sharp a screen share is, on both ends.
//!
//! Text is the content that matters, and it does not survive being shrunk
//! twice: once by the sender before encoding and again by the viewer before
//! painting. The rules live here as plain functions so they are testable
//! without the media stack.

use matrix_rtc_transport::{PublishOptions, VideoEncodingLimits, VideoSourceConfig};

use crate::view::VideoSource;

/// The largest picture a screen share publishes: 1440p on the long edge
/// (2560 px), 1440 px on the short one. Bigger screens (4K, ultrawide) are
/// scaled down to fit before encoding, as a VP8 stream at that bitrate would
/// only smear them.
const SHARE_MAX_LONG_EDGE: u32 = 2560;
const SHARE_MAX_SHORT_EDGE: u32 = 1440;

/// Frames per second of a screen share: text stays readable and the encoder
/// load stays low.
pub const SHARE_FPS: u32 = 15;

/// The most a share's top layer may use. The congestion controller still
/// goes lower on a weak link; this only keeps the ceiling above what text and
/// scrolling need at 1440p.
const SHARE_MAX_BITRATE_BPS: u64 = 7_000_000;

/// The widest picture the viewer keeps of a camera, in pixels. A tile is
/// small, so more would only cost conversion time.
const CAMERA_MAX_WIDTH: u32 = 1280;

/// The widest picture the viewer keeps of a screen share: what a share
/// publishes, so a share is never shrunk on the receiving end. Zoom and full
/// screen magnify this picture, so it has to hold the detail itself.
const SHARE_MAX_WIDTH: u32 = SHARE_MAX_LONG_EDGE;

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
pub fn share_encoding() -> VideoEncodingLimits {
    VideoEncodingLimits {
        max_bitrate_bps: Some(SHARE_MAX_BITRATE_BPS),
        max_framerate: Some(SHARE_FPS),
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
pub fn share_publish_options() -> PublishOptions {
    let mut options =
        PublishOptions::screen_share(share_source()).with_video_encoding(share_encoding());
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

/// The widest decoded picture to keep of a received video.
pub fn max_frame_width(source: VideoSource) -> u32 {
    match source {
        VideoSource::Camera => CAMERA_MAX_WIDTH,
        VideoSource::ScreenShare => SHARE_MAX_WIDTH,
    }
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
        let options = share_publish_options();
        assert!(!options.simulcast);
        assert_eq!(
            options.kind,
            matrix_rtc_transport::MediaStreamKind::ScreenShare
        );
        assert_eq!(options.video_encoding, share_encoding());
        let source = share_source();
        let video = options.video.expect("a video source");
        assert_eq!((video.width, video.height), (source.width, source.height));
    }

    #[test]
    fn a_share_sets_bitrate_and_frame_rate_explicitly() {
        let limits = share_encoding();
        assert_eq!(limits.max_framerate, Some(SHARE_FPS));
        // Above what the SDK picks for 1080p15 (1.5 Mbit/s): text in motion
        // needs room.
        assert!(limits.max_bitrate_bps.unwrap() >= 3_000_000);
    }

    #[test]
    fn a_share_is_never_shrunk_by_the_viewer() {
        let (width, _) = share_frame_size(3840, 2160).unwrap();
        assert!(max_frame_width(VideoSource::ScreenShare) >= width);
        assert!(max_frame_width(VideoSource::ScreenShare) > max_frame_width(VideoSource::Camera));
    }
}
