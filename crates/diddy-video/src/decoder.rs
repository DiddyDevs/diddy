#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! Reading the H.264 track of an MP4 or QuickTime file and decoding it into
//! frames, from any point.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use mp4::{MediaType, Mp4Reader, TrackType};
#[cfg(not(target_family = "wasm"))]
use openh264::OpenH264API;
#[cfg(not(target_family = "wasm"))]
use openh264::decoder::{Decoder, DecoderConfig, Flush};

use crate::boxes;
use crate::convert::{Converter, Matrix, YuvPlanes, fit_size};
use crate::nal::{avcc_to_annexb, parameter_sets};
use crate::present::VideoFrame;
use crate::ready::{Readiness, media_end, sample_ends};
use crate::table::SampleTable;

/// What the player needs to know before the first frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub duration: Duration,
}

/// The file's bytes, shared with the audio decoder and the media cache.
#[derive(Clone)]
struct Bytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

trait VideoSource: Read + Seek + Send {}
impl<T: Read + Seek + Send> VideoSource for T {}

/// An opened video: its H.264 track, ready to decode.
pub struct VideoFile {
    reader: Mp4Reader<Box<dyn VideoSource>>,
    track_id: u32,
    table: SampleTable,
    length_size: usize,
    /// SPS and PPS as Annex B, fed before the first sample after a reset.
    headers: Vec<u8>,
    info: VideoInfo,
    readiness: Readiness,
}

/// The message for anything that is not H.264 in MP4 or QuickTime.
const UNSUPPORTED: &str = "Diddy can only play H.264 videos in MP4 or MOV files itself";

impl VideoFile {
    /// Reads the file's header and sample tables. Fails with a short reason
    /// for files Diddy cannot play itself (another codec or container).
    pub fn open(bytes: Arc<Vec<u8>>) -> Result<Self> {
        let size = bytes.len() as u64;
        Self::open_source(Box::new(Cursor::new(Bytes(bytes))), size, false)
    }

    /// Keep a local video on disk, reading samples as playback needs them.
    pub fn from_file(file: std::fs::File) -> Result<Self> {
        let size = file.metadata()?.len();
        Self::open_source(Box::new(BufReader::new(file)), size, false)
    }

    /// Opens a video that may still be downloading: `reader` waits for the
    /// bytes it is asked for, and `size` is the length of the whole file if
    /// the server said it. Returns once the header has arrived, without
    /// waiting for what comes after the samples (see [`Self::media_end`]).
    pub fn open_stream(
        reader: impl Read + Seek + Send + 'static,
        size: Option<u64>,
    ) -> Result<Self> {
        Self::open_stream_with_end(reader, size).map(|(file, _)| file)
    }

    /// Like [`Self::open_stream`], also returning the byte offset where
    /// playable data ends so callers do not scan the container boxes twice.
    pub fn open_stream_with_end(
        reader: impl Read + Seek + Send + 'static,
        size: Option<u64>,
    ) -> Result<(Self, u64)> {
        // The header is read in small pieces; a buffer saves a wait for
        // each of them.
        let mut reader = BufReader::with_capacity(64 * 1024, reader);
        let end = media_end(&mut reader, size).context("could not read the video")?;
        reader.seek(std::io::SeekFrom::Start(0))?;
        let file = Self::open_source(Box::new(reader), end, true)?;
        Ok((file, end))
    }

    /// The end of what playing reads of an MP4 file (of `size` bytes, if
    /// known): its header and samples, without what comes after both.
    pub fn media_end(reader: &mut (impl Read + Seek), size: Option<u64>) -> Result<u64> {
        Ok(media_end(reader, size)?)
    }

    /// Up to which moment the file can be played with its first bytes.
    pub fn readiness(&self) -> Readiness {
        self.readiness.clone()
    }

    fn open_source(
        source: Box<dyn VideoSource>,
        size: u64,
        compute_readiness: bool,
    ) -> Result<Self> {
        // The MP4 reader parses whatever a sender put in the file; a panic in
        // it must not take the app down.
        catch_unwind(AssertUnwindSafe(|| {
            Self::read(source, size, compute_readiness)
        }))
        .map_err(|_| anyhow!("this video file is damaged"))?
    }

    fn read(mut source: Box<dyn VideoSource>, size: u64, compute_readiness: bool) -> Result<Self> {
        // The MP4 reader allocates what the file says; see `boxes`.
        if !boxes::check(&mut source, size).context("could not read the video")? {
            bail!(UNSUPPORTED);
        }
        source
            .seek(SeekFrom::Start(0))
            .context("could not read the video")?;
        let reader = Mp4Reader::read_header(source, size).map_err(|error| match error {
            // The download failed or stopped, which says nothing about the file.
            mp4::Error::IoError(error) => anyhow!(error).context("could not read the video"),
            _ => anyhow!(UNSUPPORTED),
        })?;
        let mut videos = reader
            .tracks()
            .values()
            .filter(|track| matches!(track.track_type(), Ok(TrackType::Video)))
            .collect::<Vec<_>>();
        videos.sort_by_key(|track| track.track_id());
        let Some(track) = videos
            .iter()
            .find(|track| matches!(track.media_type(), Ok(MediaType::H264)))
        else {
            bail!(UNSUPPORTED);
        };
        let stbl = &track.trak.mdia.minf.stbl;
        let Some(avc1) = stbl.stsd.avc1.as_ref() else {
            bail!(UNSUPPORTED);
        };
        // From the tables, or from the fragments where there are any.
        let sample_sizes = std::iter::once(stbl.stsz.sample_size)
            .chain(stbl.stsz.sample_sizes.iter().copied())
            .chain(
                track
                    .trafs
                    .iter()
                    .filter_map(|traf| traf.trun.as_ref())
                    .flat_map(|trun| trun.sample_sizes.iter().copied()),
            );
        if !boxes::sample_sizes_fit(sample_sizes, size) {
            bail!(UNSUPPORTED);
        }
        let stts: Vec<_> = stbl
            .stts
            .entries
            .iter()
            .map(|e| (e.sample_count, e.sample_delta))
            .collect();
        let ctts: Vec<_> = stbl
            .ctts
            .iter()
            .flat_map(|ctts| ctts.entries.iter())
            .map(|e| (e.sample_count, e.sample_offset))
            .collect();
        let table = SampleTable::new(
            track.timescale(),
            stbl.stsz.sample_count,
            &stts,
            &ctts,
            stbl.stss.as_ref().map(|stss| stss.entries.as_slice()),
        );
        if table.len() == 0 {
            // Fragmented files keep their samples outside the tables.
            bail!(UNSUPPORTED);
        }
        let avcc = &avc1.avcc;
        let mut sets: Vec<&[u8]> = Vec::new();
        sets.extend(
            avcc.sequence_parameter_sets
                .iter()
                .map(|s| s.bytes.as_slice()),
        );
        sets.extend(
            avcc.picture_parameter_sets
                .iter()
                .map(|s| s.bytes.as_slice()),
        );
        let headers = parameter_sets(&sets);
        let info = VideoInfo {
            width: u32::from(track.width()),
            height: u32::from(track.height()),
            duration: table.duration(track.duration()),
        };
        let track_id = track.track_id();
        let readiness = if compute_readiness {
            readiness(&reader, track_id, &table)
        } else {
            Readiness::default()
        };
        Ok(Self {
            readiness,
            track_id,
            length_size: usize::from(avcc.length_size_minus_one & 3) + 1,
            headers,
            table,
            info,
            reader,
        })
    }

    pub fn info(&self) -> VideoInfo {
        self.info
    }
}

/// Where the samples of the picture and sound tracks end and when they are
/// shown, for playing while the file downloads. Reuses `video_table` for
/// `video_track_id` instead of building its `SampleTable` a second time.
fn readiness<R: Read + Seek>(
    reader: &Mp4Reader<R>,
    video_track_id: u32,
    video_table: &SampleTable,
) -> Readiness {
    let mut readiness = Readiness::default();
    for track in reader.tracks().values() {
        if !matches!(track.track_type(), Ok(TrackType::Video | TrackType::Audio)) {
            continue;
        }
        let stbl = &track.trak.mdia.minf.stbl;
        let stsc: Vec<_> = stbl
            .stsc
            .entries
            .iter()
            .map(|e| (e.first_chunk, e.samples_per_chunk))
            .collect();
        let chunks: Vec<u64> = match (&stbl.stco, &stbl.co64) {
            (Some(stco), _) => stco.entries.iter().map(|&o| u64::from(o)).collect(),
            (None, Some(co64)) => co64.entries.clone(),
            (None, None) => continue,
        };
        let count = stbl.stsz.sample_count as usize;
        let ends = sample_ends(
            &stsc,
            &chunks,
            stbl.stsz.sample_size,
            &stbl.stsz.sample_sizes,
            count,
        );
        if track.track_id() == video_track_id {
            readiness.add(&ends, video_table);
            continue;
        }
        let stts: Vec<_> = stbl
            .stts
            .entries
            .iter()
            .map(|e| (e.sample_count, e.sample_delta))
            .collect();
        let ctts: Vec<_> = stbl
            .ctts
            .iter()
            .flat_map(|ctts| ctts.entries.iter())
            .map(|e| (e.sample_count, e.sample_offset))
            .collect();
        let table = SampleTable::new(
            track.timescale(),
            stbl.stsz.sample_count,
            &stts,
            &ctts,
            None,
        );
        readiness.add(&ends, &table);
    }
    readiness
}

/// Most pictures the decoder holds back to reorder B-frames; beyond this the
/// oldest presentation time is taken for lost.
const MAX_PENDING: usize = 16;

#[cfg(target_family = "wasm")]
pub struct VideoDecoder {
    never: std::convert::Infallible,
    pub(crate) min_interval: Duration,
}

#[cfg(target_family = "wasm")]
impl VideoDecoder {
    pub fn new(_: VideoFile, _: Duration, _: (u32, u32)) -> Result<Self> {
        bail!("H.264 decoding is unavailable in this browser build")
    }
    pub fn recycle(&mut self, _: Vec<u8>) {
        match self.never {}
    }
    pub fn info(&self) -> VideoInfo {
        match self.never {}
    }
    pub fn set_max_size(&mut self, _: (u32, u32)) {
        match self.never {}
    }
    pub fn set_playing(&mut self, _: Duration) {
        match self.never {}
    }
    pub fn seek(&mut self, _: Duration) -> Result<()> {
        match self.never {}
    }
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        match self.never {}
    }
}

/// Decodes frames in display order from a start position on, each scaled to
/// fit the size it is shown at.
#[cfg(not(target_family = "wasm"))]
pub struct VideoDecoder {
    file: VideoFile,
    decoder: Decoder,
    /// Next sample to feed, in decode order.
    next: usize,
    /// Presentation times of samples fed whose picture has not come out yet.
    /// Pictures come out in display order, so each takes the earliest.
    pending: BinaryHeap<Reverse<i64>>,
    /// Pictures shown before this are decoded (they are references) but not
    /// converted or handed over.
    skip_before: i64,
    /// Optional sampling for ambient video. Decode references normally,
    /// but avoid scaling and converting frames we will never display.
    pub(crate) min_interval: Duration,
    next_picture: Duration,
    /// The position that plays, for a decoder that cannot keep up.
    playing: Duration,
    needs_headers: bool,
    /// Pictures left in the decoder at the end of the stream.
    flushed: Option<VecDeque<VideoFrame>>,
    max_size: (u32, u32),
    scratch: Vec<u8>,
    converter: Converter,
    /// Returned BGRA buffers waiting to be reused for subsequent frames.
    recycled: Vec<Vec<u8>>,
}

/// Pictures this far behind what plays are late: from here on only some of
/// them are converted and shown, which costs more than decoding them.
const LATE: Duration = Duration::from_millis(60);
/// Between two late pictures that are shown, in the time of the video.
const LATE_INTERVAL: Duration = Duration::from_millis(100);
/// This far behind, decoding goes on from the next key frame that is due.
const LOST: Duration = Duration::from_millis(500);

/// The least time from a picture shown at `time` to the next one, when
/// `playing` plays now and `min_interval` is asked for anyway.
fn interval_after(time: Duration, playing: Duration, min_interval: Duration) -> Duration {
    if time + LATE < playing {
        min_interval.max(LATE_INTERVAL)
    } else {
        min_interval
    }
}

#[cfg(not(target_family = "wasm"))]
fn new_decoder() -> Result<Decoder> {
    // No flush after each sample: that would push out B-frame pictures
    // before the ones they come after.
    let config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
    Decoder::with_api_config(OpenH264API::from_source(), config)
        .map_err(|error| anyhow!("the video decoder could not start: {error}"))
}

#[cfg(not(target_family = "wasm"))]
impl VideoDecoder {
    /// Starts decoding `file` so that the first frame is the one on screen
    /// at `start`.
    pub fn new(file: VideoFile, start: Duration, max_size: (u32, u32)) -> Result<Self> {
        let next = file.table.start_for(start);
        let skip_before = file.table.shown_at(start);
        Ok(Self {
            file,
            decoder: new_decoder()?,
            next,
            pending: BinaryHeap::new(),
            skip_before,
            min_interval: Duration::ZERO,
            next_picture: Duration::ZERO,
            playing: Duration::ZERO,
            needs_headers: true,
            flushed: None,
            max_size,
            scratch: Vec::new(),
            converter: Converter::default(),
            recycled: Vec::new(),
        })
    }

    /// Returns a no-longer-needed BGRA buffer to the decoder so the next frame
    /// can reuse its allocation.
    pub fn recycle(&mut self, buf: Vec<u8>) {
        if self.recycled.len() < 4 && buf.capacity() > 0 {
            self.recycled.push(buf);
        }
    }

    pub fn info(&self) -> VideoInfo {
        self.file.info
    }

    /// Frames from now on fit within `max` pixels.
    pub fn set_max_size(&mut self, max: (u32, u32)) {
        self.max_size = max;
    }

    /// Says which position plays now. A decoder that is behind it leaves out
    /// pictures, so that the video keeps up with its sound.
    pub fn set_playing(&mut self, position: Duration) {
        self.playing = position;
    }

    /// Jumps to a later key frame when the next picture is long overdue.
    fn catch_up(&mut self) -> Result<()> {
        let Some(&pts) = self.file.table.pts.get(self.next) else {
            return Ok(());
        };
        if self.file.table.time(pts) + LOST < self.playing
            && let Some(key) = self.file.table.catch_up(self.next, self.playing)
        {
            tracing::debug!(playing = ?self.playing, ?key, "video behind, skipping ahead");
            let playing = self.playing;
            self.seek(key)?;
            self.playing = playing;
        }
        Ok(())
    }

    /// Goes back to the key frame before `to`; the next frame handed over is
    /// the one on screen at `to`. Flushes the existing OpenH264 decoder
    /// instead of tearing down and recreating it on every loop or seek.
    pub fn seek(&mut self, to: Duration) -> Result<()> {
        if let Some(rest) = self.flushed.take() {
            for frame in rest {
                self.recycle(frame.bgra);
            }
        }
        if self.decoder.flush_remaining().is_err() {
            self.decoder = new_decoder()?;
        }
        self.next = self.file.table.start_for(to);
        self.skip_before = self.file.table.shown_at(to);
        self.pending.clear();
        self.next_picture = Duration::ZERO;
        self.playing = to;
        self.needs_headers = true;
        Ok(())
    }

    /// The next frame in display order, `None` at the end of the video.
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        self.catch_up()?;
        loop {
            if let Some(rest) = &mut self.flushed {
                return Ok(rest.pop_front());
            }
            if self.next >= self.file.table.len() {
                self.flush()?;
                continue;
            }
            let index = self.next;
            self.next += 1;
            let sample = catch_unwind(AssertUnwindSafe(|| {
                self.file
                    .reader
                    .read_sample(self.file.track_id, index as u32 + 1)
            }))
            .map_err(|_| anyhow!("this video file is damaged"))?
            .context("could not read the video")?;
            let Some(sample) = sample else {
                continue;
            };
            self.scratch.clear();
            if std::mem::take(&mut self.needs_headers) {
                self.scratch.extend_from_slice(&self.file.headers);
            }
            if let Err(error) =
                avcc_to_annexb(&sample.bytes, self.file.length_size, &mut self.scratch)
            {
                tracing::debug!(%error, index, "skipping a damaged video sample");
                continue;
            }
            self.pending.push(Reverse(self.file.table.pts[index]));
            while self.pending.len() > MAX_PENDING {
                self.pending.pop();
            }
            let picture = match self.decoder.decode(&self.scratch) {
                Ok(picture) => picture,
                Err(error) => {
                    // Damaged pictures are skipped, as players do.
                    tracing::debug!(%error, index, "skipping a picture that did not decode");
                    continue;
                }
            };
            let Some(picture) = picture else {
                continue;
            };
            let Some(Reverse(pts)) = self.pending.pop() else {
                continue;
            };
            if pts < self.skip_before {
                continue;
            }
            let time = self.file.table.time(pts);
            if time < self.next_picture {
                continue;
            }
            self.next_picture =
                time.saturating_add(interval_after(time, self.playing, self.min_interval));
            let bgra = self.recycled.pop().unwrap_or_default();
            return Ok(Some(to_frame(
                &mut self.converter,
                &picture,
                time,
                self.max_size,
                bgra,
            )));
        }
    }

    fn flush(&mut self) -> Result<()> {
        let mut rest = VecDeque::new();
        let pictures = self.decoder.flush_remaining().unwrap_or_else(|error| {
            tracing::debug!(%error, "flushing the video decoder failed");
            Vec::new()
        });
        for picture in pictures {
            let Some(Reverse(pts)) = self.pending.pop() else {
                break;
            };
            let time = self.file.table.time(pts);
            if pts >= self.skip_before && time >= self.next_picture {
                self.next_picture =
                    time.saturating_add(interval_after(time, self.playing, self.min_interval));
                let bgra = self.recycled.pop().unwrap_or_default();
                rest.push_back(to_frame(
                    &mut self.converter,
                    &picture,
                    time,
                    self.max_size,
                    bgra,
                ));
            }
        }
        self.flushed = Some(rest);
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
fn to_frame(
    converter: &mut Converter,
    picture: &impl openh264::formats::YUVSource,
    pts: Duration,
    max: (u32, u32),
    mut bgra: Vec<u8>,
) -> VideoFrame {
    let (width, height) = picture.dimensions();
    let (width_u32, height_u32) = (
        u32::try_from(width).unwrap_or(u32::MAX),
        u32::try_from(height).unwrap_or(u32::MAX),
    );
    let target = fit_size((width_u32, height_u32), max);
    let planes = YuvPlanes {
        y: picture.y(),
        u: picture.u(),
        v: picture.v(),
        strides: picture.strides(),
        size: (width, height),
    };
    converter.convert_into(&planes, target, Matrix::for_height(height), &mut bgra);
    VideoFrame {
        pts,
        width: target.0,
        height: target.1,
        bgra,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::nal::split_annexb;
    use openh264::encoder::Encoder;
    use openh264::formats::YUVBuffer;

    /// An MP4 file with `frames` frames of `size` at 25 fps, every
    /// `key_every`-th a key frame, encoded by OpenH264 itself. Frame `i` is
    /// a flat grey of brightness `20 + 8 * (i % 25)`, so a decoded frame
    /// tells which one it is.
    pub(crate) fn test_video(frames: usize, size: (usize, usize), key_every: usize) -> Vec<u8> {
        let mut encoder = Encoder::new().expect("encoder");
        let mut samples = Vec::new();
        let mut sps = Vec::new();
        let mut pps = Vec::new();
        for i in 0..frames {
            if i % key_every == 0 {
                encoder.force_intra_frame();
            }
            let level = (20 + 8 * (i % 25)) as u8;
            let mut yuv = vec![level; size.0 * size.1];
            yuv.extend(vec![128; size.0 * size.1 / 2]);
            let source = YUVBuffer::from_vec(yuv, size.0, size.1);
            let stream = encoder.encode(&source).expect("encodes").to_vec();
            let mut sample = Vec::new();
            let mut key = false;
            for unit in split_annexb(&stream) {
                match unit.first().map(|b| b & 0x1f) {
                    Some(7) => sps = unit.to_vec(),
                    Some(8) => pps = unit.to_vec(),
                    Some(kind) => {
                        key |= kind == 5;
                        sample.extend_from_slice(&(unit.len() as u32).to_be_bytes());
                        sample.extend_from_slice(unit);
                    }
                    None => {}
                }
            }
            samples.push((sample, key));
        }
        let config = mp4::Mp4Config {
            major_brand: str::parse("isom").expect("brand"),
            minor_version: 512,
            compatible_brands: vec![str::parse("isom").expect("brand")],
            timescale: 1000,
        };
        let mut writer =
            mp4::Mp4Writer::write_start(Cursor::new(Vec::new()), &config).expect("writer");
        writer
            .add_track(&mp4::TrackConfig {
                track_type: TrackType::Video,
                timescale: 25,
                language: "und".into(),
                media_conf: mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
                    width: size.0 as u16,
                    height: size.1 as u16,
                    seq_param_set: sps,
                    pic_param_set: pps,
                }),
            })
            .expect("track");
        for (index, (bytes, key)) in samples.into_iter().enumerate() {
            writer
                .write_sample(
                    1,
                    &mp4::Mp4Sample {
                        start_time: index as u64,
                        duration: 1,
                        rendering_offset: 0,
                        is_sync: key,
                        bytes: bytes.into(),
                    },
                )
                .expect("sample");
        }
        writer.write_end().expect("end");
        writer.into_writer().into_inner()
    }

    /// The brightness a frame was encoded with, from its middle pixel.
    pub(crate) fn level(frame: &VideoFrame) -> u8 {
        let middle = ((frame.height / 2 * frame.width + frame.width / 2) * 4) as usize;
        frame.bgra[middle + 1]
    }

    fn expected_level(index: usize) -> u8 {
        // Limited-range luma 20 + 8i shown as full-range grey.
        let luma = f32::from((20 + 8 * (index % 25)) as u8);
        (1.164 * (luma - 16.)).round() as u8
    }

    fn close(a: u8, b: u8) -> bool {
        a.abs_diff(b) <= 6
    }

    #[test]
    fn a_video_decodes_every_frame_in_order() {
        let bytes = test_video(30, (64, 48), 10);
        let file = VideoFile::open(Arc::new(bytes)).expect("opens");
        assert_eq!(
            file.info(),
            VideoInfo {
                width: 64,
                height: 48,
                duration: Duration::from_millis(1200),
            }
        );
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (32, 32)).expect("decoder");
        let mut frames = Vec::new();
        while let Some(frame) = decoder.next_frame().expect("decodes") {
            frames.push(frame);
        }
        assert_eq!(frames.len(), 30);
        for (index, frame) in frames.iter().enumerate() {
            assert_eq!(frame.pts, Duration::from_millis(40 * index as u64));
            assert_eq!((frame.width, frame.height), (32, 24));
            assert_eq!(frame.bgra.len(), 32 * 24 * 4);
            assert!(
                close(level(frame), expected_level(index)),
                "frame {index}: {}",
                level(frame)
            );
        }
        assert_eq!(decoder.next_frame().expect("ends"), None);
    }

    #[test]
    fn seeking_lands_on_the_frame_on_screen_at_the_target() {
        let bytes = test_video(30, (64, 48), 10);
        let file = VideoFile::open(Arc::new(bytes)).expect("opens");
        // 0.5 s is frame 12 (shown 480..520 ms); decoding starts at key frame 10.
        let mut decoder =
            VideoDecoder::new(file, Duration::from_millis(500), (64, 48)).expect("decoder");
        let first = decoder.next_frame().expect("decodes").expect("a frame");
        assert_eq!(first.pts, Duration::from_millis(480));
        assert!(close(level(&first), expected_level(12)));
        decoder.seek(Duration::from_millis(80)).expect("seeks");
        let again = decoder.next_frame().expect("decodes").expect("a frame");
        assert_eq!(again.pts, Duration::from_millis(80));
        assert!(close(level(&again), expected_level(2)));
        decoder
            .seek(Duration::from_secs(60))
            .expect("seeks past the end");
        let last = decoder
            .next_frame()
            .expect("decodes")
            .expect("the last frame");
        assert_eq!(last.pts, Duration::from_millis(29 * 40));
        assert_eq!(decoder.next_frame().expect("ends"), None);
    }

    #[test]
    fn a_decoder_that_falls_behind_catches_up_with_what_plays() {
        let bytes = test_video(30, (64, 48), 10);
        let file = VideoFile::open(Arc::new(bytes)).expect("opens");
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (64, 48)).expect("decoder");
        let mut next = |playing: u64| {
            decoder.set_playing(Duration::from_millis(playing));
            let frame = decoder.next_frame().expect("decodes").expect("a frame");
            let index = frame.pts.as_millis() as usize / 40;
            assert!(close(level(&frame), expected_level(index)));
            frame.pts.as_millis()
        };
        assert_eq!(next(0), 0);
        // A little behind: every picture is shown.
        assert_eq!(next(60), 40);
        assert_eq!(next(100), 80);
        // Late: some are left out, but not all of them.
        assert_eq!(next(250), 120);
        assert_eq!(next(250), 240);
        // Long overdue: on from the last key frame that is due.
        assert_eq!(next(1000), 800);
        assert_eq!(next(1000), 920);
        // In time again.
        assert_eq!(next(1000), 1040);
        assert_eq!(next(1040), 1080);
    }

    #[test]
    fn a_phone_style_video_with_b_frames_and_sound_decodes_in_display_order() {
        // 64×48 at 10 fps, H.264 High with B-frames and an AAC track, by x264.
        let bytes = include_bytes!("fixtures/clip.mp4").to_vec();
        let file = VideoFile::open(Arc::new(bytes)).expect("opens");
        assert_eq!((file.info().width, file.info().height), (64, 48));
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (64, 48)).expect("decoder");
        let mut times = Vec::new();
        while let Some(frame) = decoder.next_frame().expect("decodes") {
            times.push(frame.pts.as_millis());
        }
        assert_eq!(times, vec![0, 100, 200, 300, 400]);
    }

    #[test]
    fn local_video_reads_from_disk_and_can_loop() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/fixtures/clip.mp4");
        let file = VideoFile::from_file(std::fs::File::open(path).unwrap()).unwrap();
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (64, 48)).unwrap();
        let first = decoder.next_frame().unwrap().unwrap();
        // Mid-stream seek before draining to EOF exercises flushing buffered B-frames.
        let second = decoder.next_frame().unwrap().unwrap();
        assert_eq!(second.pts, Duration::from_millis(100));
        decoder.seek(Duration::from_millis(200)).unwrap();
        let third = decoder.next_frame().unwrap().unwrap();
        assert_eq!(third.pts, Duration::from_millis(200));
        while decoder.next_frame().unwrap().is_some() {}
        decoder.seek(Duration::ZERO).unwrap();
        assert_eq!(decoder.next_frame().unwrap(), Some(first));
    }

    /// A file of which only the first `arrived` bytes have downloaded.
    struct Partial {
        bytes: Vec<u8>,
        arrived: usize,
        pos: u64,
    }

    impl Read for Partial {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let pos = self.pos as usize;
            if pos >= self.arrived {
                return Err(std::io::Error::other("not downloaded yet"));
            }
            let n = buf.len().min(self.arrived - pos);
            buf[..n].copy_from_slice(&self.bytes[pos..pos + n]);
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl Seek for Partial {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.pos = match pos {
                std::io::SeekFrom::Start(to) => to,
                std::io::SeekFrom::Current(by) => self.pos.saturating_add_signed(by),
                std::io::SeekFrom::End(by) => (self.bytes.len() as u64).saturating_add_signed(by),
            };
            Ok(self.pos)
        }
    }

    #[test]
    fn a_video_with_its_header_first_opens_before_its_samples_arrive() {
        // ftyp, moov, free, then mdat at 1546: its 8-byte header is the
        // last thing opening needs.
        let bytes = include_bytes!("fixtures/clip.mp4").to_vec();
        let size = bytes.len() as u64;
        let partial = Partial {
            bytes: bytes.clone(),
            arrived: 1554,
            pos: 0,
        };
        let file = VideoFile::open_stream(partial, Some(size)).expect("opens");
        assert_eq!((file.info().width, file.info().height), (64, 48));
        let ready = file.readiness();
        assert_eq!(ready.until(1554), Some(Duration::ZERO));
        assert_eq!(ready.until(size), None);
        // x264 put the pictures first, then the sound: with the pictures
        // and part of the sound there, part of the clip can play.
        let half = ready.until(4400).expect("not all there");
        assert!(
            half > Duration::ZERO && half < file.info().duration,
            "{half:?}"
        );
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (64, 48)).unwrap();
        assert!(
            decoder.next_frame().is_err(),
            "the samples have not arrived"
        );
    }

    #[test]
    fn a_file_that_would_make_the_reader_allocate_without_end_is_refused() {
        // Without the check each of these aborts the test process.
        for bytes in crate::boxes::tests::hostile_metadata() {
            let error = VideoFile::open(Arc::new(bytes)).err().expect("refused");
            assert_eq!(error.to_string(), UNSUPPORTED);
        }
    }

    #[test]
    fn a_sample_bigger_than_the_file_is_refused() {
        let mut bytes = include_bytes!("fixtures/clip.mp4").to_vec();
        // The first `stsz` is the video track's: one size for every sample.
        let at = bytes
            .windows(4)
            .position(|name| name == b"stsz")
            .expect("stsz");
        bytes[at + 8..at + 12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(VideoFile::open(Arc::new(bytes)).is_err());
    }

    #[test]
    fn other_files_are_refused_with_a_reason() {
        let error = VideoFile::open(Arc::new(b"not a video at all".to_vec()))
            .err()
            .expect("refused");
        assert_eq!(error.to_string(), UNSUPPORTED);
        assert!(VideoFile::open(Arc::new(Vec::new())).is_err());
    }
}
