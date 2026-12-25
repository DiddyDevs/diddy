//! Video nameplates to upload (#599): what may be uploaded, and the still
//! picture that goes with it. Everything is checked before the first byte
//! goes to the server, with the limits of the previous client.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use diddy_video::{Codec, VideoDecoder, VideoFile, VideoFrame};

use crate::profile::ImageUpload;

/// A nameplate is a short loop.
pub const MAX_NAMEPLATE_VIDEO: Duration = Duration::from_secs(15);
/// The biggest picture a video nameplate may have, in pixels: decoding more
/// than 1080p costs too much for a backdrop, so it would never play.
pub const MAX_NAMEPLATE_VIDEO_PIXELS: u64 = 1920 * 1080;
const MAX_VIDEO_BYTES: usize = 8 * 1024 * 1024;
/// The still picture fits in a square of this many pixels.
const STILL_SIZE: u32 = 960;

/// A checked video, ready to upload.
pub(super) struct VideoUpload {
    pub mime: &'static str,
    pub data: Vec<u8>,
    /// Its first frame, shown wherever the video does not play. `None` for
    /// WebM, which Diddy has no decoder for.
    pub still: Option<ImageUpload>,
}

pub(super) const WEBM: &str = "video/webm";
const MP4: &str = "video/mp4";

/// The type of a video by its content, never by its name. QuickTime and
/// plain Matroska files are not among them: other clients may not play them.
pub(super) fn sniff_video_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.get(4..8) == Some(b"ftyp") && bytes.get(8..12) != Some(b"qt  ") {
        Some(MP4)
    } else if webm_elements(bytes).any(|(id, data)| id == DOC_TYPE && data.starts_with(b"webm")) {
        Some(WEBM)
    } else {
        None
    }
}

impl VideoUpload {
    /// Checks size, length and picture of a video. Blocking: it decodes.
    pub fn from_bytes(mime: &'static str, data: Vec<u8>) -> Result<Self> {
        if data.len() > MAX_VIDEO_BYTES {
            bail!(diddy_i18n::t!(
                "This video is {{size}} MB; the limit is {{limit}} MB.",
                size = data.len().div_ceil(1024 * 1024),
                limit = MAX_VIDEO_BYTES / (1024 * 1024)
            ));
        }
        if mime == WEBM {
            check_length(webm_duration(&data))?;
            return Ok(Self {
                mime,
                data,
                still: None,
            });
        }
        let data = Arc::new(data);
        let file = VideoFile::open(data.clone())?;
        // Diddy plays H.265, but many browsers and older versions do not.
        ensure!(
            file.codec() == Codec::H264,
            diddy_i18n::t!(
                "This video is H.265, which many people’s apps cannot play. Use an H.264 video."
            )
        );
        let info = file.info();
        check_length(info.duration)?;
        ensure!(
            u64::from(info.width) * u64::from(info.height) <= MAX_NAMEPLATE_VIDEO_PIXELS,
            diddy_i18n::t!("This video is bigger than 1080p.")
        );
        let still = first_frame(file, info.duration)?;
        Ok(Self {
            mime,
            data: Arc::unwrap_or_clone(data),
            still: Some(still),
        })
    }
}

fn check_length(duration: Duration) -> Result<()> {
    ensure!(!duration.is_zero(), unplayable());
    if duration > MAX_NAMEPLATE_VIDEO {
        bail!(diddy_i18n::t!(
            "Video too long (max {{seconds}} seconds).",
            seconds = MAX_NAMEPLATE_VIDEO.as_secs()
        ));
    }
    Ok(())
}

fn unplayable() -> &'static str {
    diddy_i18n::t!("This video cannot be played here.")
}

/// The still picture: the frame at the start, a moment in because many
/// videos begin with an empty one.
fn first_frame(file: VideoFile, duration: Duration) -> Result<ImageUpload> {
    let at = Duration::from_millis(50).min(duration / 2);
    let frame = VideoDecoder::new(file, at, (STILL_SIZE, STILL_SIZE))?
        .next_frame()?
        .context(unplayable())?;
    encode_still(frame)
}

fn encode_still(frame: VideoFrame) -> Result<ImageUpload> {
    let rgb = frame
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[blue, green, red, _]| [red, green, blue])
        .collect();
    let picture = image::RgbImage::from_raw(frame.width, frame.height, rgb).context(unplayable())?;
    let mut png = Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png)?;
    ImageUpload::from_bytes(png.into_inner()).map_err(anyhow::Error::msg)
}

// WebM is a tree of elements (EBML): an id, a size and the content.
const EBML: u32 = 0x1A45_DFA3;
const DOC_TYPE: u32 = 0x4282;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;
const CLUSTER: u32 = 0x1F43_B675;
const CLUSTER_TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;

/// How long a WebM video is: what its header says or its last picture,
/// whichever is later. Recordings from browsers have no length in the
/// header. Zero when it cannot be told.
fn webm_duration(bytes: &[u8]) -> Duration {
    let mut scale = 1_000_000;
    let mut declared = 0.;
    let mut cluster = 0;
    let mut last = 0;
    for (id, data) in webm_elements(bytes) {
        match id {
            TIMESTAMP_SCALE => scale = uint(data),
            DURATION => declared = float(data),
            CLUSTER_TIMESTAMP => cluster = uint(data),
            SIMPLE_BLOCK | BLOCK => {
                // The track number, then the time within the cluster.
                if let Some((_, track)) = vint(data)
                    && let Some(&[high, low]) = data.get(track..track + 2)
                {
                    let offset = i64::from(i16::from_be_bytes([high, low]));
                    last = last.max(cluster.saturating_add_signed(offset));
                }
            }
            _ => {}
        }
    }
    let seconds = (last as f64).max(declared) * scale as f64 / 1e9;
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}

/// The elements of a WebM file in order, those inside the containers named
/// here too. A container is entered by reading on after its header, so its
/// size, which live recordings leave open, does not matter. Stops at the
/// first thing that is not an element.
fn webm_elements(bytes: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut rest = if bytes.starts_with(&EBML.to_be_bytes()) {
        bytes
    } else {
        &[]
    };
    std::iter::from_fn(move || {
        let id_len = rest.first()?.leading_zeros() as usize + 1;
        if id_len > 4 {
            return None;
        }
        let id = uint(rest.get(..id_len)?) as u32;
        let (size, size_len) = vint(&rest[id_len..])?;
        let content = &rest[id_len + size_len..];
        if matches!(id, EBML | SEGMENT | INFO | CLUSTER | BLOCK_GROUP) {
            rest = content;
            return Some((id, &[][..]));
        }
        let size = usize::try_from(size).ok()?;
        let data = content.get(..size)?;
        rest = &content[size..];
        Some((id, data))
    })
}

/// A number whose leading zero bits say how many bytes it has, and that count.
fn vint(bytes: &[u8]) -> Option<(u64, usize)> {
    let len = bytes.first()?.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let marked = uint(bytes.get(..len)?);
    Some((marked & !(1 << (7 * len)), len))
}

fn uint(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |value, &byte| (value << 8) | u64::from(byte))
}

fn float(bytes: &[u8]) -> f64 {
    let value = if let Ok(bytes) = bytes.try_into() {
        f64::from(f32::from_be_bytes(bytes))
    } else if let Ok(bytes) = bytes.try_into() {
        f64::from_be_bytes(bytes)
    } else {
        0.
    };
    if value.is_finite() { value } else { 0. }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Half a second of 64×48 H.264.
    pub const CLIP: &[u8] = include_bytes!("../../../diddy-video/src/fixtures/clip.mp4");

    fn element(id: u32, data: &[u8]) -> Vec<u8> {
        let id = id.to_be_bytes();
        let start = id.iter().position(|&byte| byte != 0).unwrap();
        let mut out = id[start..].to_vec();
        out.extend((data.len() as u32 | 0x1000_0000).to_be_bytes());
        out.extend(data);
        out
    }

    /// A WebM file with this length in its header (in ms) and a picture at
    /// each of `blocks`: the cluster's time and the time within it.
    pub fn webm(declared: Option<f32>, blocks: &[(u16, i16)]) -> Vec<u8> {
        let mut out = element(EBML, &element(DOC_TYPE, b"webm"));
        // Both with an open size, as browsers record them.
        out.extend(SEGMENT.to_be_bytes());
        out.push(0xFF);
        let mut info = element(TIMESTAMP_SCALE, &1_000_000u32.to_be_bytes());
        if let Some(ms) = declared {
            info.extend(element(DURATION, &ms.to_be_bytes()));
        }
        out.extend(element(INFO, &info));
        for (cluster, offset) in blocks {
            out.extend(CLUSTER.to_be_bytes());
            out.push(0xFF);
            out.extend(element(CLUSTER_TIMESTAMP, &cluster.to_be_bytes()));
            let [high, low] = offset.to_be_bytes();
            out.extend(element(SIMPLE_BLOCK, &[0x81, high, low, 0x80, 1, 2, 3]));
        }
        out
    }

    #[test]
    fn videos_are_recognised_by_their_content() {
        assert_eq!(sniff_video_mime(CLIP), Some("video/mp4"));
        assert_eq!(sniff_video_mime(&webm(None, &[])), Some("video/webm"));
        assert_eq!(sniff_video_mime(b"\0\0\0\x14ftypqt  \0\0"), None);
        let matroska = element(EBML, &element(DOC_TYPE, b"matroska"));
        assert_eq!(sniff_video_mime(&matroska), None);
        assert_eq!(sniff_video_mime(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(sniff_video_mime(b""), None);
    }

    #[test]
    fn a_webm_is_as_long_as_its_header_or_its_last_picture() {
        let ms = Duration::from_millis;
        assert_eq!(webm_duration(&webm(Some(2500.), &[(0, 40)])), ms(2500));
        // No length in the header, or one that is too short.
        assert_eq!(webm_duration(&webm(None, &[(0, 0), (9000, 500)])), ms(9500));
        assert_eq!(webm_duration(&webm(Some(1.), &[(20_000, -5)])), ms(19_995));
        assert_eq!(webm_duration(&webm(None, &[])), Duration::ZERO);
        // Damaged and cut files end the reading, never the app.
        let whole = webm(Some(2500.), &[(0, 0), (900, 7)]);
        for end in 0..whole.len() {
            webm_duration(&whole[..end]);
        }
        assert_eq!(webm_duration(&webm(Some(f32::NAN), &[])), Duration::ZERO);
        assert_eq!(webm_duration(&webm(Some(f32::MAX), &[])), Duration::MAX);
    }

    #[test]
    fn a_webm_from_an_encoder_is_read() {
        let video = include_bytes!("fixtures/loop.webm");
        assert_eq!(sniff_video_mime(video), Some("video/webm"));
        assert_eq!(webm_duration(video), Duration::from_millis(1500));
    }

    #[test]
    fn long_empty_and_big_videos_are_refused() {
        let refusal = |mime, data| {
            VideoUpload::from_bytes(mime, data)
                .err()
                .map(|error| error.to_string())
        };
        assert_eq!(refusal(WEBM, webm(Some(15_000.), &[])), None);
        assert_eq!(
            refusal(WEBM, webm(Some(15_001.), &[])).as_deref(),
            Some("Video too long (max 15 seconds).")
        );
        assert_eq!(
            refusal(WEBM, webm(None, &[])).as_deref(),
            Some("This video cannot be played here.")
        );
        assert_eq!(
            refusal(WEBM, vec![0; MAX_VIDEO_BYTES + 1]).as_deref(),
            Some("This video is 9 MB; the limit is 8 MB.")
        );
        assert!(refusal(MP4, b"\0\0\0\x14ftypisom".to_vec()).is_some());
    }

    #[test]
    fn a_nameplate_others_cannot_play_is_refused() {
        let hevc = include_bytes!("../../../diddy-video/src/fixtures/hevc.mp4");
        let error = VideoUpload::from_bytes(MP4, hevc.to_vec()).err().unwrap();
        assert!(error.to_string().contains("H.265"), "{error}");
    }

    #[test]
    fn an_mp4_brings_its_first_frame_as_the_still() {
        let video = VideoUpload::from_bytes(MP4, CLIP.to_vec()).unwrap();
        assert_eq!(video.data, CLIP);
        let still = video.still.unwrap();
        assert_eq!(still.mime, "image/png");
        let picture = image::load_from_memory(&still.data).unwrap();
        assert_eq!((picture.width(), picture.height()), (64, 48));
    }

    #[test]
    fn the_still_keeps_its_colours() {
        let still = encode_still(VideoFrame {
            width: 1,
            height: 1,
            pts: Duration::ZERO,
            bgra: vec![1, 2, 3, 255],
        })
        .unwrap();
        let picture = image::load_from_memory(&still.data).unwrap().to_rgb8();
        assert_eq!(picture.get_pixel(0, 0).0, [3, 2, 1]);
    }
}
