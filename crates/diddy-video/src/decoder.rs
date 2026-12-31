#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! Reading the H.264 or H.265 track of an MP4 or QuickTime file and decoding it into
//! frames, from any point.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
#[cfg(not(target_family = "wasm"))]
use openh264::OpenH264API;
#[cfg(not(target_family = "wasm"))]
use openh264::decoder::{Decoder, DecoderConfig, Flush};
#[cfg(not(target_family = "wasm"))]
use rust_h265::{Decoder as HevcDecoder, Frame as HevcFrame, PixelData, parse_hvcc, parse_nal};

use crate::convert::{Converter, Matrix, YuvPlanes, fit_size};
use crate::hevc::{HevcEntry, Leading, VISUAL_ENTRY, slice_kind};
use crate::moov::{self, Kind, Track};
use crate::nal::{avcc_to_annexb, parameter_sets};
use crate::present::VideoFrame;
use crate::ready::{Readiness, media_end, sample_ends};
use crate::table::SampleTable;
use crate::turn::Turn;

/// How the pictures of a video are coded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
}

/// What the player needs to know before the first frame: the size is the one
/// the video is shown at, after turning it the way it was recorded.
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

/// How a track's samples are given to its decoder.
enum Samples {
    /// SPS and PPS as Annex B, fed before the first sample after a reset.
    H264 {
        headers: Vec<u8>,
        length_size: usize,
    },
    H265(HevcEntry),
}

/// An opened video: its picture track, ready to decode.
pub struct VideoFile {
    source: Box<dyn VideoSource>,
    /// Where each sample of the picture track is in the file, and its size.
    places: Vec<(u64, u32)>,
    table: SampleTable,
    samples: Samples,
    turn: Turn,
    info: VideoInfo,
    readiness: Readiness,
}

/// The error for a codec or a container Diddy cannot play itself: another
/// player may, while trying again does not help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsupported;

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Diddy can only play H.264 and H.265 videos in MP4 or MOV files itself")
    }
}

impl std::error::Error for Unsupported {}

/// Largest sample read: several times an uncompressed 4K picture.
const MAX_SAMPLE: u32 = 32 * 1024 * 1024;

/// The length of the NAL unit lengths and the parameter sets of an H.264 sample entry. What
/// may follow the sets says nothing the decoder needs.
fn avc_entry(body: &[u8]) -> Option<(usize, Vec<&[u8]>)> {
    let config = moov::child(body.get(VISUAL_ENTRY..)?, b"avcC")?;
    let length_size = usize::from(config.get(4)? & 3) + 1;
    let mut rest = config.get(5..)?;
    let mut sets = Vec::new();
    // The number of sequence parameter sets, then of picture parameter sets.
    for mask in [0x1f, 0xff] {
        let (&count, after) = rest.split_first()?;
        rest = after;
        for _ in 0..count & mask {
            let length = usize::from(u16::from_be_bytes(*rest.first_chunk()?));
            sets.push(rest.get(2..2 + length)?);
            rest = &rest[2 + length..];
        }
    }
    Some((length_size, sets))
}

/// Whether samples of a track may be read from a file of `file` bytes: room is made for a
/// sample before it is read.
fn sizes_fit(track: &Track, file: u64) -> bool {
    std::iter::once(&track.fixed_size)
        .chain(&track.sizes)
        .all(|&size| size <= MAX_SAMPLE && u64::from(size) <= file)
}

/// Where the samples of a track end in the file.
fn ends_of(track: &Track) -> Vec<u64> {
    sample_ends(
        &track.per_chunk,
        &track.chunks,
        track.fixed_size,
        &track.sizes,
        track.count as usize,
    )
}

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
    /// waiting for what comes after the samples.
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

    pub fn readiness(&self) -> Readiness {
        self.readiness.clone()
    }

    fn open_source(
        source: Box<dyn VideoSource>,
        size: u64,
        compute_readiness: bool,
    ) -> Result<Self> {
        // The reader parses whatever a sender put in the file; a panic in it
        // must not take the app down.
        catch_unwind(AssertUnwindSafe(|| {
            Self::read(source, size, compute_readiness)
        }))
        .map_err(|_| anyhow!("this video file is damaged"))?
    }

    fn read(mut source: Box<dyn VideoSource>, size: u64, compute_readiness: bool) -> Result<Self> {
        // A failed or stopped download is an error here, which says nothing about the file.
        let Some(tracks) = moov::tracks(&mut source, size).context("could not read the video")?
        else {
            bail!(Unsupported);
        };
        let mut videos: Vec<&Track> = tracks
            .iter()
            .filter(|track| track.kind == Kind::Picture)
            .collect();
        videos.sort_by_key(|track| track.id);
        let h264 = videos.iter().find_map(|&track| {
            let (name, body) = &track.entry;
            (name == b"avc1").then(|| Some((track, body, avc_entry(body)?)))?
        });
        let (track, coded, samples) = if let Some((track, body, (length_size, sets))) = h264 {
            let side = |at: usize| Some(u16::from_be_bytes(*body.get(at..)?.first_chunk()?));
            let (Some(width), Some(height)) = (side(24), side(26)) else {
                bail!(Unsupported);
            };
            let samples = Samples::H264 {
                headers: parameter_sets(&sets),
                length_size,
            };
            (track, (width, height), samples)
        } else if let Some((track, entry)) = videos.iter().find_map(|&track| {
            let (name, body) = &track.entry;
            Some((track, HevcEntry::parse(name, body)?))
        }) {
            #[cfg(not(target_family = "wasm"))]
            new_hevc_decoder(&entry, 1)?;
            (track, (entry.width, entry.height), Samples::H265(entry))
        } else {
            bail!(Unsupported);
        };
        if !sizes_fit(track, size) {
            bail!(Unsupported);
        }
        let table = SampleTable::new(
            track.timescale,
            track.count,
            &track.durations,
            &track.offsets,
            track.key_frames.as_deref(),
        );
        if table.len() == 0 {
            // Fragmented files keep their samples outside the tables.
            bail!(Unsupported);
        }
        let ends = ends_of(track);
        let places = ends
            .iter()
            .enumerate()
            .map(|(index, &end)| {
                let size = match track.fixed_size {
                    0 => track.sizes.get(index).copied().unwrap_or(0),
                    size => size,
                };
                (end.saturating_sub(u64::from(size)), size)
            })
            .collect();
        let [a, b, c, d] = track.matrix;
        let turn = Turn::from_matrix(a, b, c, d);
        let (width, height) = turn.size(coded);
        let info = VideoInfo {
            width: u32::from(width),
            height: u32::from(height),
            duration: table.duration(track.duration),
        };
        let readiness = if compute_readiness {
            readiness(&tracks, track.id, &table)
        } else {
            Readiness::default()
        };
        Ok(Self {
            readiness,
            samples,
            turn,
            table,
            info,
            source,
            places,
        })
    }

    /// The bytes of sample `index` (in decode order), `None` for one the tables do not place.
    #[cfg(not(target_family = "wasm"))]
    fn sample(&mut self, index: usize) -> std::io::Result<Option<Vec<u8>>> {
        let Some(&(at, size)) = self.places.get(index) else {
            return Ok(None);
        };
        self.source.seek(SeekFrom::Start(at))?;
        let mut bytes = vec![0; size as usize];
        self.source.read_exact(&mut bytes)?;
        Ok(Some(bytes))
    }

    pub fn info(&self) -> VideoInfo {
        self.info
    }

    pub fn codec(&self) -> Codec {
        match self.samples {
            Samples::H264 { .. } => Codec::H264,
            Samples::H265(_) => Codec::H265,
        }
    }
}

/// Where the samples of the picture and sound tracks end and when they are
/// shown, for playing while the file downloads. Reuses `video_table` for
/// `video_track_id` instead of building its `SampleTable` a second time.
fn readiness(tracks: &[Track], video_track_id: u32, video_table: &SampleTable) -> Readiness {
    let mut readiness = Readiness::default();
    for track in tracks {
        if track.chunks.is_empty() {
            continue;
        }
        let ends = ends_of(track);
        if track.id == video_track_id {
            readiness.add(&ends, video_table);
            continue;
        }
        let table = SampleTable::new(
            track.timescale,
            track.count,
            &track.durations,
            &track.offsets,
            None,
        );
        readiness.add(&ends, &table);
    }
    readiness
}

/// Most pictures the decoder holds back to reorder B-frames, or because they
/// are still being decoded ([`HEVC_THREADS`]); beyond this the oldest
/// presentation time is taken for lost.
const MAX_PENDING: usize = 16 + HEVC_THREADS;
/// Most pictures of an H.265 video decoded at the same time: with two, a slow
/// computer keeps up with 1080p, and each one more holds another picture.
const HEVC_THREADS: usize = 4;

#[cfg(target_family = "wasm")]
pub struct VideoDecoder {
    never: std::convert::Infallible,
}

#[cfg(target_family = "wasm")]
impl VideoDecoder {
    pub fn new(_: VideoFile, _: Duration, _: (u32, u32)) -> Result<Self> {
        bail!("Video decoding is unavailable in this browser build")
    }
    pub(crate) fn set_min_interval(&mut self, _: Duration) {
        match self.never {}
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
    engine: Engine,
    /// Next sample to feed, in decode order.
    next: usize,
    schedule: Schedule,
    painter: Painter,
}

#[cfg(not(target_family = "wasm"))]
enum Engine {
    H264(H264),
    H265(Box<H265>),
}

#[cfg(not(target_family = "wasm"))]
struct H264 {
    decoder: Decoder,
    needs_headers: bool,
    /// Pictures left in the decoder at the end of the stream.
    flushed: Option<VecDeque<VideoFrame>>,
    /// The sample as the decoder reads it.
    scratch: Vec<u8>,
}

#[cfg(not(target_family = "wasm"))]
struct H265 {
    decoder: HevcDecoder,
    leading: Leading,
}

#[cfg(not(target_family = "wasm"))]
impl Engine {
    fn new(samples: &Samples) -> Result<Self> {
        Ok(match samples {
            Samples::H264 { .. } => Self::H264(H264 {
                decoder: new_decoder()?,
                needs_headers: true,
                flushed: None,
                scratch: Vec::new(),
            }),
            Samples::H265(entry) => {
                let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
                Self::H265(Box::new(H265 {
                    decoder: new_hevc_decoder(entry, threads.min(HEVC_THREADS))?,
                    leading: Leading::default(),
                }))
            }
        })
    }
}

/// Which of the pictures that come out of the decoder are shown, and when.
#[derive(Default)]
struct Schedule {
    /// Presentation times of samples fed whose picture has not come out yet.
    /// Pictures come out in display order, so each takes the earliest.
    pending: BinaryHeap<Reverse<i64>>,
    /// Pictures shown before this are decoded (they are references) but not
    /// converted or handed over.
    skip_before: i64,
    /// Optional sampling for ambient video. Decode references normally,
    /// but avoid scaling and converting frames we will never display.
    min_interval: Duration,
    next_picture: Duration,
    /// The position that plays, for a decoder that cannot keep up.
    playing: Duration,
}

impl Schedule {
    /// Notes that a picture shown at `pts` is in the decoder.
    fn fed(&mut self, pts: i64) {
        self.pending.push(Reverse(pts));
        while self.pending.len() > MAX_PENDING {
            self.pending.pop();
        }
    }

    /// When the picture that came out is shown; `None` if it is left out.
    fn due(&mut self, table: &SampleTable) -> Option<Duration> {
        let Reverse(pts) = self.pending.pop()?;
        let time = table.time(pts);
        if pts < self.skip_before || time < self.next_picture {
            return None;
        }
        self.next_picture =
            time.saturating_add(interval_after(time, self.playing, self.min_interval));
        Some(time)
    }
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

/// Makes the frames to show: scaled to fit, as BGRA and the right way up.
#[derive(Default)]
struct Painter {
    turn: Turn,
    max_size: (u32, u32),
    converter: Converter,
    /// A picture before it is turned.
    unturned: Vec<u8>,
    /// Returned BGRA buffers waiting to be reused for subsequent frames.
    recycled: Vec<Vec<u8>>,
}

impl Painter {
    fn paint(&mut self, planes: &YuvPlanes<'_>, pts: Duration) -> VideoFrame {
        let (width, height) = planes.size;
        let coded = (
            u32::try_from(width).unwrap_or(u32::MAX),
            u32::try_from(height).unwrap_or(u32::MAX),
        );
        let target = fit_size(coded, self.turn.size(self.max_size));
        // The lines of the standard, not of a picture held upright.
        let matrix = Matrix::for_height(height);
        let mut bgra = self.recycled.pop().unwrap_or_default();
        if self.turn == Turn::None {
            self.converter
                .convert_into(planes, target, matrix, &mut bgra);
        } else {
            self.converter
                .convert_into(planes, target, matrix, &mut self.unturned);
            self.turn.apply(&self.unturned, target, &mut bgra);
        }
        let (width, height) = self.turn.size(target);
        VideoFrame {
            pts,
            width,
            height,
            bgra,
        }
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

/// A decoder that knows the track's parameter sets. Fails for pictures it
/// cannot decode (too big, or a rare format).
#[cfg(not(target_family = "wasm"))]
fn new_hevc_decoder(entry: &HevcEntry, threads: usize) -> Result<HevcDecoder> {
    let mut decoder = HevcDecoder::new()
        .with_threads(threads)
        .with_display_order();
    for set in entry.sets.iter().filter_map(|set| parse_nal(set)) {
        decoder.decode_nal(&set).map_err(|error| {
            tracing::debug!(%error, "an H.265 video that cannot be decoded");
            Unsupported
        })?;
    }
    Ok(decoder)
}

/// The planes of an OpenH264 picture.
#[cfg(not(target_family = "wasm"))]
fn h264_planes(picture: &impl openh264::formats::YUVSource) -> YuvPlanes<'_> {
    YuvPlanes {
        y: picture.y(),
        u: picture.u(),
        v: picture.v(),
        strides: picture.strides(),
        size: picture.dimensions(),
    }
}

/// Makes a frame of an H.265 picture, whose samples may have more than 8 bits.
#[cfg(not(target_family = "wasm"))]
fn paint_h265(painter: &mut Painter, picture: HevcFrame, time: Duration) -> VideoFrame {
    let shift = picture.bit_depth.saturating_sub(8);
    let bytes = |plane: PixelData| match plane {
        PixelData::U8(samples) => samples,
        PixelData::U16(samples) => samples.iter().map(|s| (s >> shift) as u8).collect(),
    };
    let size = (picture.width as usize, picture.height as usize);
    let chroma = size.0.div_ceil(2);
    let (y, u, v) = (bytes(picture.y), bytes(picture.u), bytes(picture.v));
    let planes = YuvPlanes {
        y: &y,
        u: &u,
        v: &v,
        strides: (size.0, chroma, chroma),
        size,
    };
    painter.paint(&planes, time)
}

#[cfg(not(target_family = "wasm"))]
impl VideoDecoder {
    /// Starts decoding `file` so that the first frame is the one on screen
    /// at `start`.
    pub fn new(file: VideoFile, start: Duration, max_size: (u32, u32)) -> Result<Self> {
        Ok(Self {
            engine: Engine::new(&file.samples)?,
            next: file.table.start_for(start),
            schedule: Schedule {
                skip_before: file.table.shown_at(start),
                ..Schedule::default()
            },
            painter: Painter {
                turn: file.turn,
                max_size,
                ..Painter::default()
            },
            file,
        })
    }

    /// Leaves out pictures closer together than this.
    pub(crate) fn set_min_interval(&mut self, interval: Duration) {
        self.schedule.min_interval = interval;
    }

    /// Returns a no-longer-needed BGRA buffer to the decoder so the next frame
    /// can reuse its allocation.
    pub fn recycle(&mut self, buf: Vec<u8>) {
        if self.painter.recycled.len() < 4 && buf.capacity() > 0 {
            self.painter.recycled.push(buf);
        }
    }

    pub fn info(&self) -> VideoInfo {
        self.file.info
    }

    /// Frames from now on fit within `max` pixels.
    pub fn set_max_size(&mut self, max: (u32, u32)) {
        self.painter.max_size = max;
    }

    /// Says which position plays now. A decoder that is behind it leaves out
    /// pictures, so that the video keeps up with its sound.
    pub fn set_playing(&mut self, position: Duration) {
        self.schedule.playing = position;
    }

    /// Jumps to a later key frame when the next picture is long overdue.
    fn catch_up(&mut self) -> Result<()> {
        let Some(&pts) = self.file.table.pts.get(self.next) else {
            return Ok(());
        };
        let playing = self.schedule.playing;
        if self.file.table.time(pts) + LOST < playing
            && let Some(key) = self.file.table.catch_up(self.next, playing)
        {
            tracing::debug!(?playing, ?key, "video behind, skipping ahead");
            // A round trip through Duration can land one tick before the key frame.
            self.seek_from(key, self.file.table.pts[key], playing)?;
        }
        Ok(())
    }

    /// Goes back to the key frame before `to`; the next frame handed over is
    /// the one on screen at `to`. Flushes the existing OpenH264 decoder
    /// instead of tearing down and recreating it on every loop or seek, but
    /// only for a video without B-frames: after the flush of one that holds
    /// pictures back for their order, it decodes nothing any more.
    pub fn seek(&mut self, to: Duration) -> Result<()> {
        self.seek_from(
            self.file.table.start_for(to),
            self.file.table.shown_at(to),
            to,
        )
    }

    fn seek_from(&mut self, key: usize, skip_before: i64, playing: Duration) -> Result<()> {
        match &mut self.engine {
            Engine::H264(engine) => {
                let rest = engine.flushed.take();
                let reorders = self.file.table.reorders();
                if reorders || engine.decoder.flush_remaining().is_err() {
                    engine.decoder = new_decoder()?;
                }
                engine.needs_headers = true;
                for frame in rest.into_iter().flatten() {
                    self.recycle(frame.bgra);
                }
            }
            // All it holds are pictures that have to go.
            Engine::H265(_) => self.engine = Engine::new(&self.file.samples)?,
        }
        self.next = key;
        self.schedule = Schedule {
            skip_before,
            playing,
            min_interval: self.schedule.min_interval,
            ..Schedule::default()
        };
        Ok(())
    }

    /// The next frame in display order, `None` at the end of the video.
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        // The reader and the H.265 decoder work on whatever a sender put in
        // the file; a panic in them ends this video, not its thread.
        catch_unwind(AssertUnwindSafe(|| self.decode_next()))
            .unwrap_or_else(|_| Err(anyhow!("this video file is damaged")))
    }

    fn decode_next(&mut self) -> Result<Option<VideoFrame>> {
        self.catch_up()?;
        loop {
            // What the decoder has ready goes first.
            match &mut self.engine {
                Engine::H264(engine) => {
                    if let Some(rest) = &mut engine.flushed {
                        return Ok(rest.pop_front());
                    }
                }
                Engine::H265(engine) => {
                    let ended = self.next >= self.file.table.len();
                    let picture = match engine.decoder.next_output() {
                        None if ended => match engine.decoder.flush() {
                            None => return Ok(None),
                            last => last,
                        },
                        picture => picture,
                    };
                    if let Some(picture) = picture {
                        let Some(time) = self.schedule.due(&self.file.table) else {
                            continue;
                        };
                        return Ok(Some(paint_h265(&mut self.painter, picture, time)));
                    }
                }
            }
            if self.next >= self.file.table.len() {
                self.flush_h264();
                continue;
            }
            let index = self.next;
            self.next += 1;
            let sample = self
                .file
                .sample(index)
                .context("could not read the video")?;
            let Some(sample) = sample else {
                continue;
            };
            let pts = self.file.table.pts[index];
            match (&mut self.engine, &self.file.samples) {
                (
                    Engine::H264(engine),
                    Samples::H264 {
                        headers,
                        length_size,
                    },
                ) => {
                    engine.scratch.clear();
                    if std::mem::take(&mut engine.needs_headers) {
                        engine.scratch.extend_from_slice(headers);
                    }
                    if let Err(error) = avcc_to_annexb(&sample, *length_size, &mut engine.scratch) {
                        tracing::debug!(%error, index, "skipping a damaged video sample");
                        continue;
                    }
                    self.schedule.fed(pts);
                    let picture = match engine.decoder.decode(&engine.scratch) {
                        Ok(Some(picture)) => picture,
                        Ok(None) => continue,
                        Err(error) => {
                            // Damaged pictures are skipped, as players do.
                            tracing::debug!(%error, index, "skipping a picture that did not decode");
                            continue;
                        }
                    };
                    if let Some(time) = self.schedule.due(&self.file.table) {
                        return Ok(Some(self.painter.paint(&h264_planes(&picture), time)));
                    }
                }
                (Engine::H265(engine), Samples::H265(entry)) => {
                    let Some(kind) = slice_kind(&sample, entry.length_size) else {
                        tracing::debug!(index, "skipping a video sample without a picture");
                        continue;
                    };
                    if !engine.leading.wants(kind) {
                        continue;
                    }
                    self.schedule.fed(pts);
                    for unit in parse_hvcc(&sample, entry.length_size) {
                        // What is missing of a damaged picture is grey.
                        if let Err(error) = engine.decoder.decode_nal(&unit) {
                            tracing::debug!(%error, index, "damaged video data");
                        }
                    }
                }
                // The decoder is made for the samples.
                _ => return Ok(None),
            }
        }
    }

    /// Takes the pictures OpenH264 still holds at the end of the video.
    fn flush_h264(&mut self) {
        let Engine::H264(engine) = &mut self.engine else {
            return;
        };
        let pictures = engine.decoder.flush_remaining().unwrap_or_else(|error| {
            tracing::debug!(%error, "flushing the video decoder failed");
            Vec::new()
        });
        let mut rest = VecDeque::new();
        for picture in pictures {
            if let Some(time) = self.schedule.due(&self.file.table) {
                rest.push_back(self.painter.paint(&h264_planes(&picture), time));
            }
        }
        engine.flushed = Some(rest);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::moov::tests::boxed;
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
        mp4_of(&samples, size, &sps, &pps)
    }

    /// An MP4 file of one H.264 track at 25 fps, the header after the samples; each sample
    /// with whether it is a key frame.
    fn mp4_of(
        samples: &[(Vec<u8>, bool)],
        size: (usize, usize),
        sps: &[u8],
        pps: &[u8],
    ) -> Vec<u8> {
        let number = |value: usize| u32::try_from(value).expect("small");
        // A box of 32-bit words.
        let words = |name: &[u8; 4], words: &[u32]| {
            let body: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
            boxed(name, &body)
        };
        let count = number(samples.len());
        let (width, height) = (number(size.0), number(size.1));

        let mut config = vec![1, sps[1], sps[2], sps[3], 0xFF];
        for (mask, set) in [(0xE1, sps), (1, pps)] {
            config.push(mask);
            config.extend(u16::try_from(set.len()).expect("short").to_be_bytes());
            config.extend_from_slice(set);
        }
        let mut entry = vec![0; VISUAL_ENTRY];
        entry[7] = 1;
        entry[24..26].copy_from_slice(&u16::try_from(width).expect("small").to_be_bytes());
        entry[26..28].copy_from_slice(&u16::try_from(height).expect("small").to_be_bytes());
        entry.extend(boxed(b"avcC", &config));
        let entries = [&[0, 0, 0, 0, 0, 0, 0, 1][..], &boxed(b"avc1", &entry)].concat();

        let start = boxed(b"ftyp", b"isom\0\0\x02\0isom");
        let data: Vec<u8> = samples
            .iter()
            .flat_map(|(bytes, _)| bytes.clone())
            .collect();
        let keys: Vec<u32> = (1..)
            .zip(samples)
            .filter(|(_, (_, key))| *key)
            .map(|(at, _)| at)
            .collect();
        let sizes: Vec<u32> = samples
            .iter()
            .map(|(bytes, _)| number(bytes.len()))
            .collect();
        let table = [
            boxed(b"stsd", &entries),
            words(b"stts", &[0, 1, count, 1]),
            words(b"stss", &[&[0, number(keys.len())][..], &keys].concat()),
            words(b"stsc", &[0, 1, 1, count, 1]),
            words(b"stsz", &[&[0, 0, count][..], &sizes].concat()),
            words(b"stco", &[0, 1, number(start.len() + 8)]),
        ]
        .concat();
        // Version and flags, two times, the track, a zero, the length, two zeros, layer and
        // volume, then the matrix that leaves the picture as it is, and its size.
        let header = words(
            b"tkhd",
            &[
                3,
                0,
                0,
                1,
                0,
                count,
                0,
                0,
                0,
                0,
                0x1_0000,
                0,
                0,
                0,
                0x1_0000,
                0,
                0,
                0,
                0x4000_0000,
                width << 16,
                height << 16,
            ],
        );
        let media = [
            words(b"mdhd", &[0, 0, 0, 25, count, 0x55C4_0000]),
            boxed(b"hdlr", b"\0\0\0\0\0\0\0\0vide\0\0\0\0\0\0\0\0\0\0\0\0\0"),
            boxed(b"minf", &boxed(b"stbl", &table)),
        ]
        .concat();
        let track = boxed(b"trak", &[header, boxed(b"mdia", &media)].concat());
        [start, boxed(b"mdat", &data), boxed(b"moov", &track)].concat()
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
    fn catch_up_keeps_the_selected_key_frame_at_a_fractional_nanosecond() {
        let bytes = test_video(2, (64, 48), 1);
        let mut file = VideoFile::open(Arc::new(bytes)).expect("opens");
        file.table = SampleTable::new(90_000, 2, &[(2, 3003)], &[], None);
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (64, 48)).expect("decoder");
        decoder.set_playing(Duration::from_millis(600));
        decoder.catch_up().expect("catches up");
        assert_eq!(decoder.next, 1);
        assert_eq!(decoder.schedule.skip_before, 3003);
        assert_eq!(decoder.schedule.playing, Duration::from_millis(600));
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
    fn a_video_with_b_frames_goes_on_after_every_seek() {
        // 64×48 at 25 fps, two seconds with the default settings of x264.
        const CLIP: &[u8] = include_bytes!("fixtures/b-frames.mp4");
        for before in [0, 1, 10, 40, 50] {
            for start in [0, 20, 37, 49] {
                let file = VideoFile::open(Arc::new(CLIP.to_vec())).expect("opens");
                let mut decoder =
                    VideoDecoder::new(file, Duration::ZERO, (64, 48)).expect("decoder");
                for _ in 0..before {
                    decoder.next_frame().expect("decodes").expect("a frame");
                }
                decoder
                    .seek(Duration::from_millis(start * 40))
                    .expect("seeks");
                let mut shown = Vec::new();
                while let Some(frame) = decoder.next_frame().expect("decodes") {
                    shown.push(frame.pts.as_millis() as u64 / 40);
                }
                let all: Vec<u64> = (start..50).collect();
                assert_eq!(shown, all, "to picture {start} after {before}");
            }
        }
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

    /// 24 pictures of 128×64 at 10 fps by x265 with sound: the left half is
    /// as bright as [`expected_level`] says, the right half white. Every
    /// eighth picture is a key frame, and the three shown before one follow
    /// it in the file and refer to pictures before it (an open GOP).
    const HEVC: &[u8] = include_bytes!("fixtures/hevc.mp4");

    /// The brightness at (`x`, `y`).
    fn level_at(frame: &VideoFrame, x: u32, y: u32) -> u8 {
        frame.bgra[((y * frame.width + x) * 4 + 1) as usize]
    }

    /// Whether `frame` is the picture of [`HEVC`] that belongs to its time.
    fn assert_hevc_frame(frame: &VideoFrame, index: usize) {
        assert_eq!(frame.pts, Duration::from_millis(100 * index as u64));
        assert_eq!((frame.width, frame.height), (128, 64));
        let left = level_at(frame, 24, 32);
        assert!(close(left, expected_level(index)), "frame {index}: {left}");
        assert!(level_at(frame, 104, 32) > 245);
    }

    #[test]
    fn an_h265_video_decodes_every_frame_in_order() {
        let file = VideoFile::open(Arc::new(HEVC.to_vec())).expect("opens");
        assert_eq!(file.codec(), Codec::H265);
        assert_eq!((file.info().width, file.info().height), (128, 64));
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (128, 64)).expect("decoder");
        for index in 0..24 {
            let frame = decoder.next_frame().expect("decodes").expect("a frame");
            assert_hevc_frame(&frame, index);
        }
        assert_eq!(decoder.next_frame().expect("ends"), None);
        assert_eq!(decoder.next_frame().expect("stays at the end"), None);
    }

    #[test]
    fn seeking_in_an_h265_video_keeps_pictures_and_times_together() {
        let file = VideoFile::open(Arc::new(HEVC.to_vec())).expect("opens");
        let start = Duration::from_millis(1000);
        let mut decoder = VideoDecoder::new(file, start, (128, 64)).expect("decoder");
        // From the key frame at 0.8 s on, without the three before it.
        for index in 10..24 {
            let frame = decoder.next_frame().expect("decodes").expect("a frame");
            assert_hevc_frame(&frame, index);
        }
        assert_eq!(decoder.next_frame().expect("ends"), None);
        for target in [23, 16, 15, 7, 0] {
            let to = Duration::from_millis(100 * target as u64);
            decoder.seek(to).expect("seeks");
            let frame = decoder.next_frame().expect("decodes").expect("a frame");
            assert_hevc_frame(&frame, target);
        }
    }

    #[test]
    fn a_portrait_10_bit_video_of_a_phone_is_shown_upright() {
        // As HEVC, but with 10 bits and turned clockwise: the dark left half
        // comes to the top.
        let bytes = include_bytes!("fixtures/hevc-portrait-10bit.mp4").to_vec();
        let file = VideoFile::open(Arc::new(bytes)).expect("opens");
        assert_eq!((file.info().width, file.info().height), (64, 128));
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (32, 64)).expect("decoder");
        let frame = decoder.next_frame().expect("decodes").expect("a frame");
        assert_eq!((frame.width, frame.height), (32, 64));
        assert_eq!(frame.bgra.len(), 32 * 64 * 4);
        assert!(close(level_at(&frame, 16, 10), expected_level(0)));
        assert!(level_at(&frame, 16, 54) > 245);
    }

    #[test]
    fn damaged_h265_data_never_panics() {
        let samples = HEVC.windows(4).position(|name| name == b"mdat").unwrap() + 4;
        for step in [7, 31, 101] {
            let mut bytes = HEVC.to_vec();
            for at in (samples..bytes.len()).step_by(step) {
                bytes[at] ^= 0x55;
            }
            let file = VideoFile::open(Arc::new(bytes)).expect("the header is fine");
            let mut decoder = VideoDecoder::new(file, Duration::ZERO, (64, 32)).expect("decoder");
            let mut frames = 0;
            while let Ok(Some(_)) = decoder.next_frame() {
                frames += 1;
            }
            assert!(frames <= 24);
        }
    }

    #[test]
    fn a_codec_without_a_decoder_is_told_apart_from_a_broken_file() {
        let mut bytes = HEVC.to_vec();
        let at = bytes.windows(4).position(|name| name == b"hvc1").unwrap();
        bytes[at..at + 4].copy_from_slice(b"av01");
        let error = VideoFile::open(Arc::new(bytes)).err().expect("refused");
        assert!(error.is::<Unsupported>());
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
        // Allocating what these claim would abort the test process.
        for bytes in crate::moov::tests::hostile_files() {
            let error = VideoFile::open(Arc::new(bytes)).err().expect("refused");
            assert_eq!(error.downcast_ref(), Some(&Unsupported));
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

    /// An iPhone's recording: the sound description of QuickTime must not matter to the
    /// picture.
    #[test]
    fn a_quicktime_file_with_sound_plays() {
        let bytes = include_bytes!("fixtures/quicktime.mov").to_vec();
        let file = VideoFile::open(Arc::new(bytes)).expect("opens");
        assert_eq!(file.codec(), Codec::H264);
        assert_eq!((file.info().width, file.info().height), (64, 48));
        let mut decoder = VideoDecoder::new(file, Duration::ZERO, (64, 48)).expect("decoder");
        let mut frames = 0;
        while decoder.next_frame().expect("decodes").is_some() {
            frames += 1;
        }
        assert_eq!(frames, 8);
    }

    #[test]
    fn other_files_are_refused_with_a_reason() {
        let error = VideoFile::open(Arc::new(b"not a video at all".to_vec()))
            .err()
            .expect("refused");
        assert_eq!(error.downcast_ref(), Some(&Unsupported));
        assert!(VideoFile::open(Arc::new(Vec::new())).is_err());
    }
}
