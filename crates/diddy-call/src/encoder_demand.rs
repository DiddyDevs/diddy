//! Keeps the big buffers of the video encoder only while somebody gets the
//! picture.
//!
//! At 1440p libvpx's VP8 encoder holds about 130 MB. libwebrtc keeps the
//! encoder of a track that was unpublished for as long as the call runs: the
//! transceiver stays in the session, and livekit neither stops nor reuses it,
//! so every share of a call added another 130 MB. It also keeps it while the
//! server has paused the track because nobody watches.
//!
//! What does make the encoder let go is a picture of another size, for which it
//! starts over. So the last picture it gets, before unpublishing and when the
//! last watcher goes, is a [`miniature`] of the one before. With the first full
//! picture it is back.

#[cfg(feature = "livekit")]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

#[cfg(feature = "livekit")]
use matrix_rtc_transport::LocalTrackHandle;
use matrix_rtc_transport::{I420Buffer, SendStats, VideoFrame};

/// The longer side of a [`miniature`]: small enough to cost nothing, large
/// enough for every encoder and its simulcast layers.
const MINIATURE_SIDE: u32 = 128;

/// How often to ask whether somebody still watches.
const ASK_WHILE_WATCHED: Duration = Duration::from_secs(1);
/// How often to ask while nobody does: the first watcher must not wait.
const ASK_WHILE_IDLE: Duration = Duration::from_millis(50);

/// How long to wait before a [`miniature`], on top of the time between two
/// pictures: libwebrtc drops one that comes earlier than the frame rate allows.
pub const PAUSE: Duration = Duration::from_millis(10);

/// What the encoder gets next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Send {
    Picture,
    /// The [`miniature`] of the last picture.
    Miniature,
    Nothing,
}

/// Decides what the encoder of one published track gets.
#[derive(Clone, Debug, Default)]
pub struct EncoderDemand {
    /// The last thing sent was a full picture, so the encoder is set up for it.
    encoding: bool,
}

impl EncoderDemand {
    /// `watched`: somebody receives the track.
    pub fn next(&mut self, watched: bool) -> Send {
        let encoding = std::mem::replace(&mut self.encoding, watched);
        match (watched, encoding) {
            (true, _) => Send::Picture,
            (false, true) => Send::Miniature,
            (false, false) => Send::Nothing,
        }
    }

    /// The last thing to send before the track is unpublished.
    pub fn stop(&mut self) -> Send {
        self.next(false)
    }
}

/// Whether somebody receives the track: the server pauses every layer once
/// nobody does. Without an answer it counts as watched.
pub fn watched(stats: Option<&SendStats>) -> bool {
    stats.is_none_or(|stats| {
        stats.layers.is_empty() || stats.layers.iter().any(|layer| layer.active)
    })
}

/// Keeps asking whether somebody receives a published track, until dropped. On
/// a task of its own, as an answer can take longer than the time between two
/// pictures.
#[cfg(feature = "livekit")]
pub struct Watchers {
    watched: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

#[cfg(feature = "livekit")]
impl Watchers {
    pub fn follow(track: Arc<dyn LocalTrackHandle>) -> Self {
        let state = Arc::new(AtomicBool::new(true));
        let answer = state.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(if answer.load(Ordering::Relaxed) {
                    ASK_WHILE_WATCHED
                } else {
                    ASK_WHILE_IDLE
                })
                .await;
                answer.store(
                    watched(track.send_stats().await.as_ref()),
                    Ordering::Relaxed,
                );
            }
        });
        Self {
            watched: state,
            task,
        }
    }

    pub fn any(&self) -> bool {
        self.watched.load(Ordering::Relaxed)
    }
}

#[cfg(feature = "livekit")]
impl Drop for Watchers {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `frame` at the size of a thumbnail. A watcher who still gets it sees a
/// blurred picture for a moment instead of a black one.
pub fn miniature(frame: &VideoFrame) -> VideoFrame {
    let from = &frame.buffer;
    let step = from.width.max(from.height).div_ceil(MINIATURE_SIDE).max(1);
    // Even sides, as I420 stores one colour sample per 2x2 pixels.
    let side = |side: u32| (side / step).max(2).next_multiple_of(2);
    let (width, height) = (side(from.width), side(from.height));
    let plane = |data: &[u8], stride: u32, from_width: u32, from_height: u32, w: u32, h: u32| {
        let mut out = Vec::with_capacity((w * h) as usize);
        for row in 0..h {
            let row = (row * step).min(from_height.saturating_sub(1));
            for col in 0..w {
                let col = (col * step).min(from_width.saturating_sub(1));
                let at = row as usize * stride as usize + col as usize;
                out.push(data.get(at).copied().unwrap_or(128));
            }
        }
        out
    };
    let (chroma_w, chroma_h) = (from.width.div_ceil(2), from.height.div_ceil(2));
    let (w, h) = (width / 2, height / 2);
    VideoFrame {
        buffer: I420Buffer {
            width,
            height,
            data_y: plane(
                &from.data_y,
                from.stride_y,
                from.width,
                from.height,
                width,
                height,
            ),
            stride_y: width,
            data_u: plane(&from.data_u, from.stride_u, chroma_w, chroma_h, w, h),
            stride_u: w,
            data_v: plane(&from.data_v, from.stride_v, chroma_w, chroma_h, w, h),
            stride_v: w,
        },
        rotation: frame.rotation,
        timestamp_us: frame.timestamp_us,
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use matrix_rtc_transport::{SendLayerStats, VideoRotation};

    use super::*;

    fn stats(active: &[bool]) -> SendStats {
        SendStats {
            layers: active
                .iter()
                .map(|active| SendLayerStats {
                    active: *active,
                    ..Default::default()
                })
                .collect(),
            codec: None,
        }
    }

    /// A picture whose left half is black and whose right half is white.
    fn halves(width: u32, height: u32, stride: u32) -> VideoFrame {
        let (chroma_w, chroma_h) = (width.div_ceil(2), height.div_ceil(2));
        VideoFrame {
            buffer: I420Buffer {
                width,
                height,
                data_y: (0..stride * height)
                    .map(|at| if at % stride < width / 2 { 16 } else { 235 })
                    .collect(),
                stride_y: stride,
                data_u: vec![90; (chroma_w * chroma_h) as usize],
                stride_u: chroma_w,
                data_v: vec![160; (chroma_w * chroma_h) as usize],
                stride_v: chroma_w,
            },
            rotation: VideoRotation::Deg90,
            timestamp_us: 7,
        }
    }

    #[test]
    fn a_track_is_watched_while_the_server_wants_any_layer() {
        assert!(watched(Some(&stats(&[true]))));
        assert!(watched(Some(&stats(&[true, false, false]))));
        assert!(!watched(Some(&stats(&[false]))));
        assert!(!watched(Some(&stats(&[false, false, false]))));
    }

    #[test]
    fn without_an_answer_a_track_counts_as_watched() {
        assert!(watched(None));
        assert!(watched(Some(&stats(&[]))));
    }

    #[test]
    fn a_miniature_is_the_same_picture_in_small() {
        let small = miniature(&halves(2560, 1440, 2624));
        let buffer = &small.buffer;
        assert_eq!((buffer.width, buffer.height), (128, 72));
        let row = &buffer.data_y[..128];
        assert!(row[..64].iter().all(|y| *y == 16) && row[64..].iter().all(|y| *y == 235));
        assert_eq!(buffer.data_y.len(), 128 * 72);
        assert_eq!(buffer.data_u, vec![90; 64 * 36]);
        assert_eq!(buffer.data_v, vec![160; 64 * 36]);
        assert_eq!(
            (small.rotation, small.timestamp_us),
            (VideoRotation::Deg90, 7)
        );
    }

    #[test]
    fn a_miniature_of_any_size_has_even_sides_and_whole_planes() {
        for (w, h) in [
            (1, 1),
            (3, 3),
            (127, 65),
            (801, 601),
            (1440, 2560),
            (5120, 2),
        ] {
            let buffer = miniature(&halves(w, h, w)).buffer;
            assert!(buffer.width.is_multiple_of(2), "{w}x{h}");
            assert!(buffer.height.is_multiple_of(2), "{w}x{h}");
            assert!((2..=MINIATURE_SIDE).contains(&buffer.width), "{w}x{h}");
            assert!((2..=MINIATURE_SIDE).contains(&buffer.height), "{w}x{h}");
            assert_eq!(buffer.data_y.len() as u32, buffer.width * buffer.height);
            assert_eq!(buffer.data_u.len() as u32, buffer.width * buffer.height / 4);
        }
    }
}
