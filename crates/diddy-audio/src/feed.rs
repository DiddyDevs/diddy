//! Sound that plays while it is decoded (#640): a thread decodes a file that
//! may still be downloading into pieces of PCM, and a rodio source plays
//! them as they come. The player waits for enough sound before it starts or
//! goes on; should it run out anyway, the source plays silence and keeps
//! time, so the picture of a video stays in step.

use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use anyhow::{Result, bail};
use rodio::source::SeekError;

use crate::track::{MAX_TRACK_SAMPLES, decode_opus, decode_packets, open_symphonia};

#[derive(Default)]
struct Pieces {
    /// Where each piece starts, in samples over all channels.
    starts: Vec<usize>,
    pieces: Vec<Arc<[i16]>>,
    len: usize,
}

impl Pieces {
    /// The piece holding sample `index`, with where it starts.
    fn find(&self, index: usize) -> Option<(usize, Arc<[i16]>)> {
        if index >= self.len {
            return None;
        }
        let piece = self.starts.partition_point(|&start| start <= index) - 1;
        Some((self.starts[piece], self.pieces[piece].clone()))
    }
}

#[derive(Default)]
struct Inner {
    /// Sample rate and channels, from the first piece on.
    format: OnceLock<(u32, u16)>,
    pieces: RwLock<Pieces>,
    /// Lock-free mirror of `pieces.len` so `FeedSource::next` does not acquire
    /// `pieces.read()` on every audio sample while waiting for the decoder.
    decoded_len: AtomicUsize,
    /// Everything is decoded (or decoding failed).
    done: AtomicBool,
    error: Mutex<Option<String>>,
}

/// The sound of a file being decoded. Cheap to clone; decoding stops when
/// the last clone is gone.
#[derive(Clone, Default)]
pub struct PcmFeed(Arc<Inner>);

/// The file as symphonia reads it: shared, so a second attempt can read it
/// again, and with the length up to the end of the samples (what comes
/// after them is not waited for).
///
/// Symphonia opens a seekable MP4 by skipping to the end of its samples
/// first, which waits for the whole download. Opened as a stream, it stops
/// where the samples start; only a file with its header at the end needs to
/// be opened as seekable (and download completely first).
///
/// The samples themselves are always read as seekable: symphonia takes the
/// packets of all tracks in the order of their times, which is not their
/// order in the file. In a stream it gives up on the first one that lies
/// further back than its 32 KB buffer.
struct Source<R> {
    inner: Arc<Mutex<R>>,
    len: Option<u64>,
    seekable: Arc<AtomicBool>,
}

impl<R: Read> Read for Source<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner
            .lock()
            .map_err(|_| std::io::Error::other("the reader is gone"))?
            .read(buf)
    }
}

impl<R: Seek> Seek for Source<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner
            .lock()
            .map_err(|_| std::io::Error::other("the reader is gone"))?
            .seek(pos)
    }
}

impl<R: Read + Seek + Send + Sync> symphonia::core::io::MediaSource for Source<R> {
    fn is_seekable(&self) -> bool {
        self.seekable.load(Ordering::Relaxed)
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

impl PcmFeed {
    /// Decodes `reader` on a thread of its own. `len` is how much of the
    /// file to read (the whole file when `None`); `extension` helps to find
    /// the format, as in [`crate::decode_track`].
    pub fn decode<R>(reader: R, len: Option<u64>, extension: &str) -> Self
    where
        R: Read + Seek + Send + Sync + 'static,
    {
        let feed = Self::default();
        let weak = Arc::downgrade(&feed.0);
        let extension = extension.to_owned();
        let spawned = std::thread::Builder::new()
            .name("diddy-sound".into())
            .spawn(move || {
                let result = run(reader, len, &extension, &weak);
                if let Some(inner) = weak.upgrade() {
                    if let Err(error) = result {
                        if inner.format.get().is_some() {
                            // A video goes on without its sound from here.
                            tracing::warn!("decoding sound stopped: {error:#}");
                        } else {
                            // Also a video without sound.
                            tracing::debug!("no sound to decode: {error:#}");
                        }
                        if let Ok(mut slot) = inner.error.lock() {
                            *slot = Some(format!("{error:#}"));
                        }
                    }
                    inner.done.store(true, Ordering::Release);
                }
            });
        if let Err(error) = spawned {
            feed.fail(format!("could not start decoding the sound: {error}"));
        }
        feed
    }

    fn fail(&self, error: String) {
        if let Ok(mut slot) = self.0.error.lock() {
            *slot = Some(error);
        }
        self.0.done.store(true, Ordering::Release);
    }

    /// Sample rate and channels, once the first sound is decoded.
    pub fn format(&self) -> Option<(u32, u16)> {
        self.0.format.get().copied()
    }

    /// How much is decoded.
    pub fn duration(&self) -> Duration {
        let Some((rate, channels)) = self.format() else {
            return Duration::ZERO;
        };
        let len = self.0.pieces.read().map_or(0, |pieces| pieces.len);
        samples_to_time(len, rate, channels)
    }

    /// Decoding is over: everything is there, or it failed.
    pub fn finished(&self) -> bool {
        self.0.done.load(Ordering::Acquire)
    }

    /// Why decoding stopped early, if it did.
    pub fn error(&self) -> Option<String> {
        self.0.error.lock().ok().and_then(|error| error.clone())
    }

    /// Adds decoded samples; refuses a change of format.
    pub(crate) fn push(&self, rate: u32, channels: u16, piece: Vec<i16>) -> Result<()> {
        if *self.0.format.get_or_init(|| (rate, channels)) != (rate, channels) {
            bail!("the sample rate or channels change within the audio");
        }
        let mut pieces = self
            .0
            .pieces
            .write()
            .map_err(|_| anyhow::anyhow!("the sound is gone"))?;
        if pieces.len + piece.len() > MAX_TRACK_SAMPLES {
            bail!("this audio is too long to play here");
        }
        let start = pieces.len;
        pieces.len += piece.len();
        pieces.starts.push(start);
        pieces.pieces.push(piece.into());
        self.0.decoded_len.store(pieces.len, Ordering::Release);
        Ok(())
    }

    /// A rodio source from `start`. `None` until the format is known.
    pub(crate) fn source(&self, start: Duration) -> Option<FeedSource> {
        let (rate, channels) = self.format()?;
        let mut source = FeedSource {
            feed: self.clone(),
            rate,
            channels,
            position: 0,
            piece: None,
        };
        source.position = time_to_samples(start, rate, channels);
        Some(source)
    }
}

fn samples_to_time(samples: usize, rate: u32, channels: u16) -> Duration {
    let frames = samples as u64 / u64::from(channels.max(1));
    Duration::from_micros(frames * 1_000_000 / u64::from(rate.max(1)))
}

/// The first sample at `time`, on a frame boundary.
fn time_to_samples(time: Duration, rate: u32, channels: u16) -> usize {
    let frames = (time.as_secs_f64() * f64::from(rate)) as usize;
    frames.saturating_mul(usize::from(channels.max(1)))
}

/// Coalesce small decoded packets (~20 ms) into larger chunks before pushing
/// into [`PcmFeed`] to avoid tens of thousands of tiny `Arc<[i16]>` allocations
/// on long tracks while still keeping startup latency low.
const FEED_CHUNK_SAMPLES: usize = 32_768;

struct Coalescer<'a> {
    feed: &'a Weak<Inner>,
    format: Option<(u32, u16)>,
    pending: Vec<i16>,
    pushed_first: bool,
}

impl<'a> Coalescer<'a> {
    fn new(feed: &'a Weak<Inner>) -> Self {
        Self {
            feed,
            format: None,
            pending: Vec::new(),
            pushed_first: false,
        }
    }

    fn push(&mut self, rate: u32, channels: u16, piece: Vec<i16>) -> Result<()> {
        if piece.is_empty() {
            return Ok(());
        }
        if let Some(prev) = self.format
            && prev != (rate, channels)
        {
            self.flush()?;
            // Forward so `PcmFeed::push` rejects the format change consistently.
            return self.send(rate, channels, piece);
        }
        self.format = Some((rate, channels));
        // Push the very first packet immediately so `PcmFeed::format()` and
        // playback startup happen without waiting for a full coalesced chunk.
        if !self.pushed_first {
            self.pushed_first = true;
            return self.send(rate, channels, piece);
        }
        if self.pending.is_empty() && piece.len() >= FEED_CHUNK_SAMPLES {
            return self.send(rate, channels, piece);
        }
        if self.pending.is_empty() {
            self.pending.reserve(FEED_CHUNK_SAMPLES);
        }
        self.pending.extend_from_slice(&piece);
        if self.pending.len() >= FEED_CHUNK_SAMPLES {
            let chunk = std::mem::take(&mut self.pending);
            self.send(rate, channels, chunk)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if !self.pending.is_empty()
            && let Some((rate, channels)) = self.format
        {
            let chunk = std::mem::take(&mut self.pending);
            self.send(rate, channels, chunk)?;
        }
        Ok(())
    }

    fn send(&self, rate: u32, channels: u16, piece: Vec<i16>) -> Result<()> {
        let Some(inner) = self.feed.upgrade() else {
            bail!("the sound is no longer needed");
        };
        PcmFeed(inner).push(rate, channels, piece)
    }
}

fn run<R>(mut reader: R, len: Option<u64>, extension: &str, feed: &Weak<Inner>) -> Result<()>
where
    R: Read + Seek + Send + Sync + 'static,
{
    let mut coalescer = Coalescer::new(feed);
    let mut magic = [0u8; 4];
    let ogg = match reader.read_exact(&mut magic) {
        Ok(()) => &magic == b"OggS",
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => false,
        Err(error) => return Err(error.into()),
    };
    reader.seek(SeekFrom::Start(0))?;
    if ogg {
        let mut started = false;
        let result = decode_opus(&mut reader, &mut |rate, channels, piece| {
            started = true;
            coalescer.push(rate, channels, piece)
        });
        match result {
            Ok(()) => return coalescer.flush(),
            Err(error) if started => {
                let _ = coalescer.flush();
                return Err(error);
            }
            // An Ogg file of another codec (Vorbis, FLAC) goes on below.
            Err(error) => tracing::debug!(%error, "not an Ogg Opus file"),
        }
        reader.seek(SeekFrom::Start(0))?;
    }
    // Opened as a stream first, as it arrives; then, if that did not work
    // (an MP4 with its header at the end), as a seekable file.
    let reader = Arc::new(Mutex::new(reader));
    let seekable = Arc::new(AtomicBool::new(false));
    let source = || {
        Box::new(Source {
            inner: reader.clone(),
            len,
            seekable: seekable.clone(),
        })
    };
    let streamed = open_symphonia(source(), extension);
    seekable.store(true, Ordering::Relaxed);
    let format = match streamed {
        Ok(format) => format,
        Err(error) => {
            tracing::debug!("opening the sound as a stream failed: {error:#}");
            reader
                .lock()
                .map_err(|_| anyhow::anyhow!("the reader is gone"))?
                .seek(SeekFrom::Start(0))?;
            open_symphonia(source(), extension)?
        }
    };
    let result = decode_packets(format, &mut |rate, channels, piece| {
        coalescer.push(rate, channels, piece)
    });
    // What was decoded before an error still plays.
    let flushed = coalescer.flush();
    result.and(flushed)
}

/// Plays a [`PcmFeed`] from some point.
pub(crate) struct FeedSource {
    feed: PcmFeed,
    rate: u32,
    channels: u16,
    position: usize,
    /// The piece last played from, with where it starts.
    piece: Option<(usize, Arc<[i16]>)>,
}

impl Iterator for FeedSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let index = self.position;
        let cached = self
            .piece
            .as_ref()
            .filter(|(start, piece)| (*start..*start + piece.len()).contains(&index));
        if cached.is_none() {
            // Fast lock-free check: avoid acquiring the RwLock on every sample
            // when playback is ahead of the decoder or after EOF.
            let available = self.feed.0.decoded_len.load(Ordering::Acquire);
            if index >= available {
                if self.feed.finished() {
                    if index >= self.feed.0.decoded_len.load(Ordering::Acquire) {
                        return None;
                    }
                } else {
                    self.position += 1;
                    return Some(0.);
                }
            }
            let found = self.feed.0.pieces.read().ok()?.find(index);
            match found {
                Some(piece) => self.piece = Some(piece),
                None if self.feed.finished() => {
                    // Sound that ended before it was all decoded still ends.
                    let len = self.feed.0.pieces.read().ok()?.len;
                    if index >= len {
                        return None;
                    }
                    self.piece = self.feed.0.pieces.read().ok()?.find(index);
                }
                None => {
                    // Not decoded yet: silence that keeps time.
                    self.position += 1;
                    return Some(0.);
                }
            }
        }
        let (start, piece) = self.piece.as_ref()?;
        let sample = *piece.get(index - start)?;
        self.position += 1;
        Some(f32::from(sample) / f32::from(i16::MAX))
    }
}

impl rodio::Source for FeedSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.position = time_to_samples(pos, self.rate, self.channels);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::time::Instant;

    use super::*;

    fn wait_until(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !what() {
            assert!(Instant::now() < deadline, "took too long");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn pieces_are_found_by_sample() {
        let feed = PcmFeed::default();
        feed.push(1000, 2, vec![1, 2, 3, 4]).unwrap();
        feed.push(1000, 2, vec![5, 6]).unwrap();
        let pieces = feed.0.pieces.read().unwrap();
        assert_eq!(pieces.find(0).unwrap().0, 0);
        assert_eq!(pieces.find(3).unwrap().0, 0);
        assert_eq!(pieces.find(4).unwrap().0, 4);
        assert!(pieces.find(6).is_none());
        drop(pieces);
        assert_eq!(feed.duration(), Duration::from_millis(3));
        assert!(feed.push(2000, 2, vec![7, 8]).is_err());
    }

    #[test]
    fn the_source_plays_silence_until_the_sound_arrives_and_ends_after_it() {
        let feed = PcmFeed::default();
        feed.push(1000, 1, vec![i16::MAX, 0]).unwrap();
        let mut source = feed.source(Duration::ZERO).unwrap();
        assert_eq!(source.next(), Some(1.0));
        assert_eq!(source.next(), Some(0.0));
        // Not decoded yet: silence, and time goes on.
        assert_eq!(source.next(), Some(0.0));
        assert_eq!(source.position, 3);
        feed.push(1000, 1, vec![0, i16::MAX, i16::MAX]).unwrap();
        assert_eq!(source.next(), Some(1.0));
        feed.0.done.store(true, Ordering::Release);
        assert_eq!(source.next(), Some(1.0));
        assert_eq!(source.next(), None);
    }

    #[test]
    fn the_source_seeks_ahead_of_what_is_decoded() {
        use rodio::Source as _;
        let feed = PcmFeed::default();
        feed.push(1000, 2, (0..200).collect()).unwrap();
        let mut source = feed.source(Duration::from_millis(10)).unwrap();
        assert_eq!(source.next(), Some(20. / f32::from(i16::MAX)));
        source.try_seek(Duration::from_secs(1)).unwrap();
        assert_eq!(source.next(), Some(0.));
        source.try_seek(Duration::from_millis(50)).unwrap();
        assert_eq!(source.next(), Some(100. / f32::from(i16::MAX)));
    }

    #[test]
    fn the_sound_of_a_video_decodes_in_the_background() {
        let video = include_bytes!("../../diddy-video/src/fixtures/clip.mp4").to_vec();
        let whole = crate::decode_track(Arc::new(video.clone()), "mp4").unwrap();
        let len = video.len() as u64;
        let feed = PcmFeed::decode(Cursor::new(video), Some(len), "mp4");
        wait_until(|| feed.finished());
        assert_eq!(feed.error(), None);
        assert_eq!(feed.format(), Some((whole.sample_rate, whole.channels)));
        assert_eq!(feed.duration(), whole.duration());
        let mut source = feed.source(Duration::ZERO).unwrap();
        let played: Vec<f32> = std::iter::from_fn(|| source.next()).collect();
        assert_eq!(played.len(), whole.samples.len());
    }

    /// The clip as cameras and encoders write longer ones: its sound lies
    /// further behind the pictures of the same moment than symphonia's
    /// buffer reaches back.
    fn clip_with_the_sound_far_from_the_pictures() -> Vec<u8> {
        const APART: usize = 256 * 1024;
        let mut video = include_bytes!("../../diddy-video/src/fixtures/clip.mp4").to_vec();
        let find = |bytes: &[u8], from: usize, kind: &[u8; 4]| {
            from + bytes[from..]
                .windows(4)
                .position(|window| window == kind)
                .expect("a box of the clip")
        };
        let read = |bytes: &[u8], at: usize| {
            u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
        };
        // The samples once more further back, where the sound track points.
        let media = find(&video, 0, b"mdat") - 4;
        let samples = video[media..].to_vec();
        let moved = (video.len() + APART - media) as u32;
        video.resize(video.len() + APART, 0);
        video.extend_from_slice(&samples);
        let length = (video.len() - media) as u32;
        video[media..media + 4].copy_from_slice(&length.to_be_bytes());
        let sound = find(&video, 0, b"soun");
        let offsets = find(&video, sound, b"stco") + 8;
        for index in 0..read(&video, offsets) as usize {
            let at = offsets + 4 + index * 4;
            let offset = read(&video, at) + moved;
            video[at..at + 4].copy_from_slice(&offset.to_be_bytes());
        }
        video
    }

    #[test]
    fn sound_far_from_its_pictures_decodes_to_the_end() {
        let video = clip_with_the_sound_far_from_the_pictures();
        let whole = crate::decode_track(Arc::new(video.clone()), "mp4").unwrap();
        let len = video.len() as u64;
        let feed = PcmFeed::decode(Cursor::new(video), Some(len), "mp4");
        wait_until(|| feed.finished());
        assert_eq!(feed.error(), None);
        assert_eq!(feed.duration(), whole.duration());
    }

    /// A file of which only the first `arrived` bytes have downloaded.
    struct Partial {
        bytes: Cursor<Vec<u8>>,
        arrived: u64,
    }

    impl Read for Partial {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let left = self.arrived.saturating_sub(self.bytes.position());
            if left == 0 {
                return Err(std::io::Error::other("not downloaded yet"));
            }
            let n = buf.len().min(left as usize);
            self.bytes.read(&mut buf[..n])
        }
    }

    impl Seek for Partial {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.bytes.seek(pos)
        }
    }

    #[test]
    fn sound_plays_before_the_end_of_the_file_has_arrived() {
        // The clip keeps its sound after its pictures, up to byte 5220.
        let video = include_bytes!("../../diddy-video/src/fixtures/clip.mp4").to_vec();
        let len = video.len() as u64;
        let partial = Partial {
            bytes: Cursor::new(video),
            arrived: 4800,
        };
        let feed = PcmFeed::decode(partial, Some(len), "mp4");
        wait_until(|| feed.finished());
        assert!(feed.duration() > Duration::ZERO, "nothing decoded");
        assert!(feed.error().is_some(), "the rest has not arrived");
    }

    #[test]
    fn a_voice_message_decodes_in_the_background() {
        let mut stream = crate::voice_encode::OggOpusStream::new().expect("encoder");
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        stream.push(&tone).expect("encodes");
        let file = stream.finish().expect("file");
        let feed = PcmFeed::decode(Cursor::new(file), None, "ogg");
        wait_until(|| feed.finished());
        assert_eq!(feed.error(), None);
        assert_eq!(feed.format(), Some((48_000, 1)));
        assert_eq!(feed.duration(), Duration::from_secs(1));
    }

    #[test]
    fn garbage_ends_with_an_error_and_no_sound() {
        let feed = PcmFeed::decode(Cursor::new(b"not audio at all".to_vec()), None, "mp3");
        wait_until(|| feed.finished());
        assert!(feed.error().is_some());
        assert!(feed.source(Duration::ZERO).is_none());
    }
}
