//! Sound that plays while it is decoded (#640): a thread decodes a file that
//! may still be downloading into pieces of PCM, and a rodio source plays
//! them as they come. The player waits for enough sound before it starts or
//! goes on; should it run out anyway, the source plays silence and keeps
//! time, so the picture of a video stays in step.
//!
//! Only a window of the sound around the playing is kept (#816): the decoder
//! waits while enough is decoded ahead, and decodes again from elsewhere
//! after a seek outside of the window. The rules are in [`crate::window`].

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::{Result, bail};
use rodio::source::SeekError;
use symphonia::core::formats::FormatReader;

use crate::track::{
    MAX_TRACK_SAMPLES, OpusPackets, Packets, Seeked, SymphoniaPackets, open_symphonia,
};
use crate::window::{Job, Look, Window};

/// How much of a file whose header says how long it is is kept: about 40 seconds of 48 kHz
/// stereo, 8 MB, three quarters of it ahead of the playing. A jump out of it is decoded from the
/// file, which is on disk.
const WINDOW_SAMPLES: usize = 4 * 1024 * 1024;
/// How much of a file whose header does not state its length (e.g. Ogg Opus) is kept: 16 MB
/// (~87 s of 48 kHz stereo or ~2m 54s mono), so normal voice messages decode whole while long
/// streams still roll instead of pinning 128 MB of PCM.
const UNKNOWN_WINDOW_SAMPLES: usize = 8 * 1024 * 1024;
/// A position this much ahead of what is decoded is reached by decoding on rather than by
/// jumping there.
const NEAR: Duration = Duration::from_secs(10);
/// How many samples a silent source plays before it looks again for sound that came meanwhile.
const LOOK_EVERY: u32 = 256;

/// How much of a sound is kept.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// For a file whose header says how long it is.
    known: usize,
    /// For one that does not.
    unknown: usize,
    /// How far ahead of what is decoded a position is reached by decoding on.
    near: Duration,
}

impl Limits {
    /// A window of `samples` for every file, for tests.
    #[cfg(test)]
    pub(crate) fn of(samples: usize, near: Duration) -> Self {
        Self {
            known: samples,
            unknown: samples,
            near,
        }
    }
}

const LIMITS: Limits = Limits {
    known: WINDOW_SAMPLES,
    unknown: UNKNOWN_WINDOW_SAMPLES,
    near: NEAR,
};

struct State {
    window: Window,
    /// Only the newest source can move the decoder.
    newest: u64,
    /// Where [`PcmFeed::prepare`] was told to start before the format was known.
    prepared: Option<Duration>,
}

/// What the decoder thread and the players share.
struct Shared {
    /// Sample rate and channels, from the first piece on.
    format: OnceLock<(u32, u16)>,
    near: Duration,
    state: Mutex<State>,
    /// The decoder waits on this for a change of the window.
    wake: Condvar,
    /// Counts the changes of the window by the decoder, so that a source that waits for sound
    /// knows when to look.
    version: AtomicU64,
    error: Mutex<Option<String>>,
    /// The length that the header of the file says.
    header: OnceLock<Duration>,
    /// Where the sound ends, in samples, once the decoder came to the end of the file.
    exact: OnceLock<usize>,
    /// The feed is gone: the decoder stops.
    closed: AtomicBool,
}

impl Shared {
    fn new(capacity: usize, near: Duration) -> Self {
        Self {
            format: OnceLock::new(),
            near,
            state: Mutex::new(State {
                window: Window::new(capacity, 0),
                prepared: None,
                newest: 0,
            }),
            wake: Condvar::new(),
            version: AtomicU64::new(0),
            error: Mutex::new(None),
            header: OnceLock::new(),
            exact: OnceLock::new(),
            closed: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The window changed (with the lock held): the decoder looks again, sources look when they
    /// next miss.
    fn changed(&self) {
        self.version.fetch_add(1, Ordering::Release);
        self.wake.notify_all();
    }

    /// The decoder delivers a piece that begins at sample `at`; refuses a change of format.
    fn deliver(&self, at: usize, rate: u32, channels: u16, piece: Vec<i16>) -> Result<()> {
        let mut state = self.lock();
        if self.format.set((rate, channels)).is_ok() {
            state.window.set_channels(usize::from(channels));
            state.window.near = time_to_samples(self.near, rate, channels);
            if let Some(start) = state.prepared.take() {
                state.window.want(time_to_samples(start, rate, channels));
            }
        } else if self.format.get() != Some(&(rate, channels)) {
            bail!("the sample rate or channels change within the audio");
        }
        state.window.push(at, piece.into());
        self.changed();
        Ok(())
    }

    /// The sound ends at sample `at`.
    fn end(&self, at: usize) {
        let mut state = self.lock();
        state.window.end_at(at);
        self.changed();
    }

    /// Decoding stopped at sample `at` for `error`.
    fn fail(&self, at: usize, error: &anyhow::Error) {
        if self.format.get().is_some() {
            // A video goes on without its sound from here.
            tracing::warn!("decoding sound stopped: {error:#}");
        } else {
            // Also a video without sound.
            tracing::debug!("no sound to decode: {error:#}");
        }
        if let Ok(mut slot) = self.error.lock() {
            *slot = Some(format!("{error:#}"));
        }
        self.end(at);
    }

    /// Waits for something to decode, and says what. Not the `avoid`ed job, which just failed.
    #[cfg(not(target_family = "wasm"))]
    fn next_job(&self, avoid: Option<usize>) -> Next {
        let mut state = self.lock();
        loop {
            if self.closed.load(Ordering::Acquire) {
                return Next::Stop;
            }
            match state.window.job() {
                Job::Decode(at) if Some(at) != avoid => return Next::Decode(at),
                // All of it is there: nothing more to decode, the file can be let go.
                Job::Wait if state.window.complete() => return Next::Stop,
                _ => {}
            }
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    #[cfg(target_family = "wasm")]
    async fn next_job(&self, avoid: Option<usize>) -> Next {
        // Yield between decode chunks so input and Web Audio can run.
        let mut wait = 0;
        loop {
            gloo_timers::future::TimeoutFuture::new(wait).await;
            if self.closed.load(Ordering::Acquire) {
                return Next::Stop;
            }
            let state = self.lock();
            match state.window.job() {
                Job::Decode(at) if Some(at) != avoid => return Next::Decode(at),
                Job::Wait if state.window.complete() => return Next::Stop,
                _ => wait = 50,
            }
        }
    }

    /// Whether the playing went somewhere that the decoder has to jump to.
    fn jump_wanted(&self) -> bool {
        let state = self.lock();
        matches!(state.window.job(), Job::Decode(at) if at != state.window.end())
    }

    /// Where the playing is: the decoder has to be where it goes on from. Only for the newest
    /// source.
    fn report(&self, id: u64, position: usize) {
        let mut state = self.lock();
        if state.newest == id {
            state.window.want(position);
            self.wake.notify_all();
        }
    }
}

enum Next {
    Decode(usize),
    Stop,
}

struct Inner(Arc<Shared>);

impl Drop for Inner {
    fn drop(&mut self) {
        // With the lock held, so that the decoder does not miss it between looking and waiting.
        let _state = self.0.lock();
        self.0.closed.store(true, Ordering::Release);
        self.0.wake.notify_all();
    }
}

impl Default for Inner {
    fn default() -> Self {
        Self(Arc::new(Shared::new(MAX_TRACK_SAMPLES, NEAR)))
    }
}

/// How long a sound is, and how far that can be trusted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoundLength {
    /// Where the sound ends: the decoder came to the end of the file.
    Exact(Duration),
    /// What the header of the file says.
    Stated(Duration),
}

impl SoundLength {
    pub fn duration(self) -> Duration {
        match self {
            Self::Exact(length) | Self::Stated(length) => length,
        }
    }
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

/// A file that symphonia reads, which can be opened again from its start.
struct SymphoniaFile<R> {
    reader: Arc<Mutex<R>>,
    len: Option<u64>,
    seekable: Arc<AtomicBool>,
    extension: String,
}

impl<R: Read + Seek + Send + Sync + 'static> SymphoniaFile<R> {
    fn rewind(&self) -> Result<()> {
        self.reader
            .lock()
            .map_err(|_| anyhow::anyhow!("the reader is gone"))?
            .seek(SeekFrom::Start(0))?;
        Ok(())
    }

    fn open(&self) -> Result<Box<dyn FormatReader>> {
        let source = || {
            Box::new(Source {
                inner: self.reader.clone(),
                len: self.len,
                seekable: self.seekable.clone(),
            })
        };
        // Opened as a stream first, as it arrives; then, if that did not work
        // (an MP4 with its header at the end), as a seekable file.
        self.seekable.store(false, Ordering::Relaxed);
        self.rewind()?;
        let streamed = open_symphonia(source(), &self.extension);
        self.seekable.store(true, Ordering::Relaxed);
        match streamed {
            Ok(format) => Ok(format),
            Err(error) => {
                tracing::debug!("opening the sound as a stream failed: {error:#}");
                self.rewind()?;
                open_symphonia(source(), &self.extension)
            }
        }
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
        Self::decode_in(reader, len, extension, LIMITS)
    }

    pub(crate) fn decode_in<R>(reader: R, len: Option<u64>, extension: &str, limits: Limits) -> Self
    where
        R: Read + Seek + Send + Sync + 'static,
    {
        let feed = Self(Arc::new(Inner(Arc::new(Shared::new(
            limits.unknown,
            limits.near,
        )))));
        // The thread does not keep the feed alive: it ends when the last clone is gone.
        let shared = feed.shared().clone();
        let extension = extension.to_owned();
        let decode = move || async move {
            if let Err(error) = run(reader, len, &extension, &shared, limits).await {
                shared.fail(0, &error);
            }
        };
        #[cfg(target_family = "wasm")]
        wasm_bindgen_futures::spawn_local(decode());
        #[cfg(not(target_family = "wasm"))]
        let spawned = std::thread::Builder::new()
            .name("diddy-sound".into())
            .spawn(move || futures_executor::block_on(decode()));
        #[cfg(not(target_family = "wasm"))]
        if let Err(error) = spawned {
            let error = anyhow::anyhow!("could not start decoding the sound: {error}");
            feed.shared().fail(0, &error);
        }
        feed
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.0.0
    }

    /// Sample rate and channels, once the first sound is decoded.
    pub fn format(&self) -> Option<(u32, u16)> {
        self.shared().format.get().copied()
    }

    /// How much is decoded from the playing on: up to where the playing can go without waiting.
    /// While the playing is somewhere that is not decoded, nothing lies ahead of it.
    pub fn duration(&self) -> Duration {
        let Some((rate, channels)) = self.format() else {
            return Duration::ZERO;
        };
        let until = self.shared().lock().window.decoded_until();
        samples_to_time(until, rate, channels)
    }

    /// Everything from the playing to the end of the sound is there, or decoding failed before.
    pub fn finished(&self) -> bool {
        self.shared().lock().window.finished()
    }

    /// Why decoding stopped early, if it did.
    pub fn error(&self) -> Option<String> {
        self.shared()
            .error
            .lock()
            .ok()
            .and_then(|error| error.clone())
    }

    /// How long the sound is: exact once the decoder came to the end of the file, else what the
    /// header says, if it does.
    pub fn length(&self) -> Option<SoundLength> {
        let (rate, channels) = self.format()?;
        let shared = self.shared();
        if let Some(samples) = shared.exact.get() {
            return Some(SoundLength::Exact(samples_to_time(
                *samples, rate, channels,
            )));
        }
        shared.header.get().copied().map(SoundLength::Stated)
    }

    /// Tells the decoder where the sound will be played from, so that it decodes from there
    /// next instead of from the start. Also before the format is known.
    pub fn prepare(&self, start: Duration) {
        let shared = self.shared();
        let mut state = shared.lock();
        match self.format() {
            Some((rate, channels)) => state.window.want(time_to_samples(start, rate, channels)),
            None => state.prepared = Some(start),
        }
        drop(state);
        shared.wake.notify_all();
    }

    /// The decoder waits because enough is decoded ahead of the playing: no more will come
    /// until the playing moves on.
    pub fn full(&self) -> bool {
        self.shared().lock().window.full()
    }

    /// Adds decoded samples after the last.
    #[cfg(test)]
    pub(crate) fn push(&self, rate: u32, channels: u16, piece: Vec<i16>) -> Result<()> {
        let at = self.shared().lock().window.end();
        self.shared().deliver(at, rate, channels, piece)
    }

    /// The sound ends where it is decoded to.
    #[cfg(test)]
    pub(crate) fn end(&self) {
        let at = self.shared().lock().window.end();
        self.shared().end(at);
    }

    /// A rodio source from `start`. `None` until the format is known.
    pub(crate) fn source(&self, start: Duration) -> Option<FeedSource> {
        let (rate, channels) = self.format()?;
        let position = time_to_samples(start, rate, channels);
        let mut state = self.shared().lock();
        state.newest += 1;
        state.window.want(position);
        self.shared().wake.notify_all();
        Some(FeedSource {
            feed: self.clone(),
            id: state.newest,
            rate,
            channels,
            position,
            piece: None,
            version: 0,
            quiet: 0,
        })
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

/// Small decoded packets (~20 ms) are put together to chunks before they are delivered to avoid
/// tens of thousands of tiny `Arc<[i16]>` allocations on long tracks while still keeping startup
/// latency low.
const FEED_CHUNK_SAMPLES: usize = 32_768;

/// What the decoder has decoded and not delivered yet.
struct Chunk {
    /// Where the first sample is.
    at: usize,
    samples: Vec<i16>,
}

impl Chunk {
    fn add(&mut self, samples: Vec<i16>) {
        if self.samples.is_empty() {
            self.samples = samples;
        } else {
            self.samples.extend_from_slice(&samples);
        }
    }

    /// Where the decoder is: behind what it has decoded.
    fn end(&self) -> usize {
        self.at + self.samples.len()
    }

    /// Goes on from `at` without what is decoded.
    fn restart(&mut self, at: usize) {
        self.at = at;
        self.samples.clear();
    }
}

/// Delivers what is in the chunk.
fn flush(shared: &Shared, chunk: &mut Chunk, format: Option<(u32, u16)>) -> Result<()> {
    let Some((rate, channels)) = format.filter(|_| !chunk.samples.is_empty()) else {
        return Ok(());
    };
    let at = chunk.at;
    let samples = std::mem::take(&mut chunk.samples);
    chunk.at += samples.len();
    shared.deliver(at, rate, channels, samples)
}

/// How decoding for a chunk ended.
enum Outcome {
    /// The chunk was delivered.
    Delivered,
    /// The playing went elsewhere: what was decoded is no use.
    Abandoned,
    /// The end of the file, and what was decoded before it is delivered.
    End,
    Failed(anyhow::Error),
    Closed,
}

/// Decodes packets until there are enough for a chunk.
fn decode_chunk(
    shared: &Shared,
    decoder: &mut dyn Packets,
    chunk: &mut Chunk,
    fresh: &mut bool,
    format: &mut Option<(u32, u16)>,
) -> Outcome {
    loop {
        if shared.closed.load(Ordering::Acquire) {
            return Outcome::Closed;
        }
        let packet = match decoder.next() {
            Ok(Some(packet)) => packet,
            // What was decoded before an error still plays.
            Ok(None) => {
                return flush(shared, chunk, *format)
                    .map_or_else(Outcome::Failed, |()| Outcome::End);
            }
            Err(error) => {
                let _ = flush(shared, chunk, *format);
                return Outcome::Failed(error);
            }
        };
        if packet.samples.is_empty() {
            continue;
        }
        let packet_format = (packet.rate, packet.channels);
        if format.is_some_and(|format| format != packet_format) {
            let _ = flush(shared, chunk, *format);
            let error = anyhow::anyhow!("the sample rate or channels change within the audio");
            return Outcome::Failed(error);
        }
        *format = Some(packet_format);
        chunk.add(packet.samples);
        // The first piece after a start or a jump goes out at once, so that there is sound soon
        // and the format is known.
        if std::mem::take(fresh) || chunk.samples.len() >= FEED_CHUNK_SAMPLES {
            return flush(shared, chunk, *format)
                .map_or_else(Outcome::Failed, |()| Outcome::Delivered);
        }
        // Between packets only a jump matters, so that a seek is answered soon.
        if shared.jump_wanted() {
            chunk.restart(chunk.end());
            return Outcome::Abandoned;
        }
    }
}

async fn run<R>(
    mut reader: R,
    len: Option<u64>,
    extension: &str,
    shared: &Shared,
    limits: Limits,
) -> Result<()>
where
    R: Read + Seek + Send + Sync + 'static,
{
    let mut magic = Vec::new();
    reader.by_ref().take(8).read_to_end(&mut magic)?;
    let ogg = magic.starts_with(b"OggS");
    let mp4 = magic.get(4..8) == Some(b"ftyp");
    reader.seek(SeekFrom::Start(0))?;
    if ogg {
        match OpusPackets::new(&mut reader) {
            Ok(mut opus) => return serve(shared, &mut opus, limits).await,
            // An Ogg file of another codec (Vorbis, FLAC) goes on below.
            Err(error) => tracing::debug!(%error, "not an Ogg Opus file"),
        }
        reader.seek(SeekFrom::Start(0))?;
    }
    let file = Arc::new(SymphoniaFile {
        reader: Arc::new(Mutex::new(reader)),
        len,
        seekable: Arc::new(AtomicBool::new(false)),
        extension: extension.to_owned(),
    });
    let format = file.open()?;
    let reopened = file.clone();
    let reopen = Box::new(move || reopened.open());
    let mut packets = SymphoniaPackets::new(format, mp4, Some(reopen))?;
    serve(shared, &mut packets, limits).await
}

/// Decodes what the window wants, until the feed is gone or all of the sound is there.
async fn serve(shared: &Shared, decoder: &mut dyn Packets, limits: Limits) -> Result<()> {
    let header = decoder.length();
    if let Some(length) = header {
        let _ = shared.header.set(length);
    }
    shared.lock().window.capacity = if header.is_some() {
        limits.known
    } else {
        limits.unknown
    };
    let mut chunk = Chunk {
        at: 0,
        samples: Vec::new(),
    };
    let mut format = None;
    // Where the decoder is; nowhere after it failed.
    let mut stand = Some(0);
    let mut fresh = true;
    // A job that failed is not tried again until the window wants something else.
    let mut avoid = None;
    loop {
        #[cfg(target_family = "wasm")]
        let next = shared.next_job(avoid.take()).await;
        #[cfg(not(target_family = "wasm"))]
        let next = shared.next_job(avoid.take());
        let Next::Decode(job) = next else {
            return Ok(());
        };
        let channels = format.map_or(1, |(_, channels)| usize::from(channels));
        if stand != Some(job) {
            fresh = true;
            chunk.restart(job);
            match decoder.seek((job / channels) as u64) {
                Ok(Seeked::Ready) => {}
                Ok(Seeked::End(frames)) => {
                    let end = frames as usize * channels;
                    stand = Some(end);
                    // If the window does not take the end, it is not asked again.
                    avoid = Some(job);
                    shared.end(end);
                    continue;
                }
                Err(error) => {
                    stand = None;
                    avoid = Some(job);
                    shared.fail(job, &error);
                    continue;
                }
            }
        }
        match decode_chunk(shared, decoder, &mut chunk, &mut fresh, &mut format) {
            Outcome::Delivered | Outcome::Abandoned => stand = Some(chunk.end()),
            Outcome::End => {
                // Nothing came after a jump: the sound ends before the place.
                let end = if fresh {
                    decoder.position() as usize * channels
                } else {
                    chunk.end()
                };
                let _ = shared.exact.set(end);
                stand = Some(end);
                avoid = Some(job);
                shared.end(end);
            }
            Outcome::Failed(error) => {
                stand = None;
                avoid = Some(job);
                shared.fail(chunk.at, &error);
            }
            Outcome::Closed => return Ok(()),
        }
    }
}

/// Plays a [`PcmFeed`] from some point.
pub(crate) struct FeedSource {
    feed: PcmFeed,
    /// Of the sources of the feed, only the newest tells where the playing is.
    id: u64,
    rate: u32,
    channels: u16,
    position: usize,
    /// The piece last played from, with where it starts.
    piece: Option<(usize, Arc<[i16]>)>,
    /// What the window was when it was looked at last.
    version: u64,
    /// Samples of silence played since then; none: look at the next sample.
    quiet: u32,
}

impl FeedSource {
    fn report(&self) {
        self.feed.shared().report(self.id, self.position);
    }

    /// Looks for the sound at the position, and tells the decoder where the playing is.
    fn look(&mut self) -> Look {
        let shared = self.feed.shared();
        let mut state = shared.lock();
        let newest = state.newest == self.id;
        if newest {
            state.window.want(self.position);
        }
        let look = state.window.find(self.position);
        self.version = shared.version.load(Ordering::Acquire);
        drop(state);
        if newest {
            shared.wake.notify_all();
        }
        look
    }

    fn cached(&self, index: usize) -> Option<f32> {
        let (start, piece) = self.piece.as_ref()?;
        let sample = piece.get(index.checked_sub(*start)?)?;
        Some(f32::from(*sample) / f32::from(i16::MAX))
    }
}

impl Iterator for FeedSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let index = self.position;
        // The piece played from last: no lock for the samples in it.
        if let Some(sample) = self.cached(index) {
            self.position += 1;
            return Some(sample);
        }
        // Silence that keeps time: look again when something came, and now and then anyway,
        // which tells the decoder where the playing got to.
        let version = self.feed.shared().version.load(Ordering::Acquire);
        if (1..LOOK_EVERY).contains(&self.quiet) && self.version == version {
            self.quiet += 1;
            self.position += 1;
            return Some(0.);
        }
        match self.look() {
            Look::Piece(start, piece) => {
                self.quiet = 0;
                self.piece = Some((start, piece));
                self.position += 1;
                Some(self.cached(index).unwrap_or(0.))
            }
            // The sound is over.
            Look::Over => None,
            // Not decoded yet: silence that keeps time.
            Look::NotYet => {
                self.quiet = 1;
                self.position += 1;
                Some(0.)
            }
        }
    }
}

impl rodio::Source for FeedSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        crate::rodio_format(self.channels, self.rate).0
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        crate::rodio_format(self.channels, self.rate).1
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.position = time_to_samples(pos, self.rate, self.channels);
        self.quiet = 0;
        // At once: a paused source takes no samples, and the decoder is to start on the way.
        self.report();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

    use rodio::Source as _;

    use super::*;

    fn wait_until(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !what() {
            assert!(Instant::now() < deadline, "took too long");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_delayed_report_cannot_move_the_decoder_after_a_seek() {
        let feed = PcmFeed::default();
        feed.push(1000, 1, vec![1, 2]).unwrap();
        let old = feed.source(Duration::ZERO).unwrap();
        let new = feed.source(Duration::from_secs(60)).unwrap();
        // The old source had already decided to report when the seek took the lock.
        feed.shared().report(old.id, old.position);
        assert_eq!(feed.shared().lock().window.job(), Job::Decode(new.position));
    }

    #[test]
    fn pieces_are_found_by_sample() {
        let feed = PcmFeed::default();
        feed.push(1000, 2, vec![1, 2, 3, 4]).unwrap();
        feed.push(1000, 2, vec![5, 6]).unwrap();
        let state = feed.shared().lock();
        assert!(matches!(state.window.find(0), Look::Piece(0, _)));
        assert!(matches!(state.window.find(3), Look::Piece(0, _)));
        assert!(matches!(state.window.find(4), Look::Piece(4, _)));
        assert!(matches!(state.window.find(6), Look::NotYet));
        drop(state);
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
        feed.end();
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
    fn a_wav_with_ftyp_in_its_sound_plays_in_a_clip_in_a_whole_file_and_while_streamed() {
        let mut bytes = wav(300);
        bytes[44..48].copy_from_slice(b"ftyp");
        let clip = crate::decode::decode(bytes.clone(), "wav").expect("clip");
        assert_eq!(clip.samples.len(), 300);
        let whole = crate::track::decode_track(Arc::new(bytes.clone()), "wav").expect("whole file");
        assert_eq!(whole.samples.len(), 300);
        let len = bytes.len() as u64;
        let feed = PcmFeed::decode(Cursor::new(bytes), Some(len), "wav");
        wait_until(|| feed.finished());
        assert_eq!(feed.error(), None);
        let mut source = feed.source(Duration::ZERO).unwrap();
        let played: Vec<f32> = std::iter::from_fn(|| source.next()).collect();
        assert_eq!(played.len(), 300);
    }

    #[test]
    fn a_wav_of_which_only_the_beginning_has_arrived_plays_already() {
        let bytes = wav(20_000);
        let len = bytes.len() as u64;
        // A few packets of the 40 044 bytes.
        let partial = Partial {
            bytes: Cursor::new(bytes),
            arrived: 44 + 8_000,
        };
        let feed = PcmFeed::decode(partial, Some(len), "wav");
        wait_until(|| feed.finished());
        assert!(feed.duration() > Duration::ZERO, "nothing played");
        assert!(feed.error().is_some(), "the rest has not arrived");
    }

    #[test]
    fn an_mp3_of_which_only_the_beginning_has_arrived_plays_already() {
        let bytes = include_bytes!("fixtures/silence.mp3").to_vec();
        let len = bytes.len() as u64;
        let partial = Partial {
            bytes: Cursor::new(bytes),
            arrived: 400,
        };
        let feed = PcmFeed::decode(partial, Some(len), "mp3");
        wait_until(|| feed.finished());
        assert!(feed.duration() > Duration::ZERO, "nothing played");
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
        assert_eq!(
            feed.length(),
            Some(SoundLength::Exact(Duration::from_secs(1)))
        );
    }

    #[test]
    fn garbage_ends_with_an_error_and_no_sound() {
        let feed = PcmFeed::decode(Cursor::new(b"not audio at all".to_vec()), None, "mp3");
        wait_until(|| feed.finished());
        assert!(feed.error().is_some());
        assert!(feed.source(Duration::ZERO).is_none());
    }

    // What follows is for sound longer than the window (#816).

    /// A 16-bit mono WAV of `count` samples at 8 kHz, whose sample `i` is `counter(i)`.
    fn wav(count: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(44 + count * 2);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&((36 + count * 2) as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8000u32.to_le_bytes());
        bytes.extend_from_slice(&16_000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&((count * 2) as u32).to_le_bytes());
        for i in 0..count {
            bytes.extend_from_slice(&counter(i).to_le_bytes());
        }
        bytes
    }

    /// Sample `index` of those WAVs: never the same twice within a window.
    fn counter(index: usize) -> i16 {
        (index % 30_011) as i16
    }

    /// What the decoder makes of a 16-bit sample: it goes through `f32` and back.
    fn decoded(sample: i16) -> i16 {
        crate::track::to_i16(f32::from(sample) / 32768.)
    }

    fn at(index: usize) -> Duration {
        Duration::from_micros(index as u64 * 125)
    }

    /// 5 s at 8 kHz.
    const NEAR_SAMPLES: usize = 40_000;

    fn small_window(samples: usize) -> Limits {
        Limits::of(samples, at(NEAR_SAMPLES))
    }

    /// The next sample from the decoder: waits for it instead of playing silence. `None` once the
    /// sound is over.
    fn take(source: &mut FeedSource) -> Option<i16> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let index = source.position;
            let sample = source.next()?;
            if source.cached(index).is_some() {
                return Some(crate::track::to_i16(sample));
            }
            // Silence: the decoder is not there yet.
            assert!(Instant::now() < deadline, "no sound at {index}");
            source.position = index;
            source.quiet = 0;
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[track_caller]
    fn assert_counter(source: &mut FeedSource, from: usize, count: usize) {
        for index in from..from + count {
            assert_eq!(
                take(source),
                Some(decoded(counter(index))),
                "sample {index}"
            );
        }
    }

    fn held(feed: &PcmFeed) -> usize {
        feed.shared().lock().window.len()
    }

    fn started_at(feed: &PcmFeed) -> usize {
        feed.shared().lock().window.start()
    }

    #[test]
    fn a_sound_longer_than_the_window_plays_from_start_to_end_in_memory_of_its_size() {
        const COUNT: usize = 400_000;
        const WINDOW: usize = 100_000;
        let bytes = wav(COUNT);
        let len = bytes.len() as u64;
        let feed = PcmFeed::decode_in(Cursor::new(bytes), Some(len), "wav", small_window(WINDOW));
        wait_until(|| feed.format().is_some());
        assert_eq!(feed.length(), Some(SoundLength::Stated(at(COUNT))));
        let mut source = feed.source(Duration::ZERO).unwrap();
        let mut most = 0;
        for index in 0..COUNT {
            assert_eq!(
                take(&mut source),
                Some(decoded(counter(index))),
                "sample {index}"
            );
            if index % 1024 == 0 {
                most = most.max(held(&feed));
            }
        }
        assert_eq!(take(&mut source), None);
        assert!(most <= WINDOW + FEED_CHUNK_SAMPLES, "held {most}");
        assert!(started_at(&feed) > 0, "nothing was let go");
        assert!(feed.finished());
        assert_eq!(feed.error(), None);
        assert_eq!(feed.length(), Some(SoundLength::Exact(at(COUNT))));
    }

    #[test]
    fn seeking_to_what_was_let_go_and_far_ahead_gives_the_right_sound() {
        const COUNT: usize = 400_000;
        let bytes = wav(COUNT);
        let len = bytes.len() as u64;
        let feed = PcmFeed::decode_in(Cursor::new(bytes), Some(len), "wav", small_window(100_000));
        wait_until(|| feed.format().is_some());
        let mut source = feed.source(Duration::ZERO).unwrap();
        assert_counter(&mut source, 0, 300_000);
        assert!(started_at(&feed) > 1000);
        // Back to a part that is gone, then past the window.
        source.try_seek(at(1000)).unwrap();
        assert_counter(&mut source, 1000, 5000);
        source.try_seek(at(360_000)).unwrap();
        assert_counter(&mut source, 360_000, 5000);
        // And back again, near and far.
        source.try_seek(at(358_000)).unwrap();
        assert_counter(&mut source, 358_000, 100);
        source.try_seek(at(100_000)).unwrap();
        assert_counter(&mut source, 100_000, 100);
        // Up to the end, where it ends.
        source.try_seek(at(COUNT - 10)).unwrap();
        assert_counter(&mut source, COUNT - 10, 10);
        assert_eq!(take(&mut source), None);
    }

    /// How a video background loops (#836): a new source from the start, after the end.
    #[test]
    fn a_new_source_plays_the_start_again_after_the_end_of_a_long_sound() {
        const COUNT: usize = 400_000;
        let bytes = wav(COUNT);
        let len = bytes.len() as u64;
        let feed = PcmFeed::decode_in(Cursor::new(bytes), Some(len), "wav", small_window(100_000));
        wait_until(|| feed.format().is_some());
        let mut source = feed.source(at(COUNT - 10)).unwrap();
        assert_counter(&mut source, COUNT - 10, 10);
        assert_eq!(take(&mut source), None);
        assert!(started_at(&feed) > 0, "the start is still held");
        let mut again = feed.source(Duration::ZERO).unwrap();
        assert_counter(&mut again, 0, 1000);
    }

    #[test]
    fn sound_past_its_end_is_over() {
        let bytes = wav(100_000);
        let len = bytes.len() as u64;
        let feed = PcmFeed::decode_in(Cursor::new(bytes), Some(len), "wav", small_window(20_000));
        wait_until(|| feed.format().is_some());
        let mut source = feed.source(Duration::ZERO).unwrap();
        assert_counter(&mut source, 0, 10);
        source.try_seek(Duration::from_secs(3600)).unwrap();
        assert_eq!(take(&mut source), None);
        // The end is known now, and so is the sound up to it.
        assert!(feed.finished());
        assert_eq!(feed.error(), None);
        source.try_seek(at(90_000)).unwrap();
        assert_counter(&mut source, 90_000, 100);
    }

    #[test]
    fn a_player_that_starts_late_gets_there_without_decoding_what_comes_before() {
        const COUNT: usize = 400_000;
        let bytes = wav(COUNT);
        let len = bytes.len() as u64;
        let feed = PcmFeed::decode_in(Cursor::new(bytes), Some(len), "wav", small_window(100_000));
        feed.prepare(at(350_000));
        wait_until(|| feed.duration() >= at(350_000 + 4000) && feed.format().is_some());
        // It was not decoded up to here.
        assert!(started_at(&feed) >= 300_000, "{}", started_at(&feed));
        let mut source = feed.source(at(350_000)).unwrap();
        assert_counter(&mut source, 350_000, 1000);
    }

    #[test]
    fn the_decoder_stops_with_the_last_of_the_feed_even_while_it_waits() {
        struct Tracked {
            bytes: Cursor<Vec<u8>>,
            dropped: Arc<AtomicBool>,
        }
        impl Read for Tracked {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.bytes.read(buf)
            }
        }
        impl Seek for Tracked {
            fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
                self.bytes.seek(pos)
            }
        }
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Release);
            }
        }
        let bytes = wav(400_000);
        let len = bytes.len() as u64;
        let dropped = Arc::new(AtomicBool::new(false));
        let reader = Tracked {
            bytes: Cursor::new(bytes),
            dropped: dropped.clone(),
        };
        let feed = PcmFeed::decode_in(reader, Some(len), "wav", small_window(100_000));
        // It decodes the window and waits for the playing to come close.
        wait_until(|| feed.full());
        std::thread::sleep(Duration::from_millis(50));
        assert!(!dropped.load(Ordering::Acquire));
        let source = feed.source(Duration::ZERO).unwrap();
        drop(feed);
        // A source that plays keeps the sound.
        std::thread::sleep(Duration::from_millis(50));
        assert!(!dropped.load(Ordering::Acquire));
        drop(source);
        wait_until(|| dropped.load(Ordering::Acquire));
    }

    /// A file of which only the first `open` bytes can be read; reading further waits.
    struct Gate {
        bytes: Cursor<Vec<u8>>,
        open: Arc<AtomicU64>,
    }

    impl Read for Gate {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            loop {
                let open = self.open.load(Ordering::Acquire);
                let left = open.saturating_sub(self.bytes.position());
                if left > 0 {
                    let n = buf.len().min(left as usize);
                    return self.bytes.read(&mut buf[..n]);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    impl Seek for Gate {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.bytes.seek(pos)
        }
    }

    #[test]
    fn a_decoder_that_waits_for_the_download_does_not_stop_the_sound_that_is_there() {
        const COUNT: usize = 400_000;
        let bytes = wav(COUNT);
        let len = bytes.len() as u64;
        // 140k samples have arrived: the window of 100k, and some.
        let open = Arc::new(AtomicU64::new(44 + 280_000));
        let gate = Gate {
            bytes: Cursor::new(bytes),
            open: open.clone(),
        };
        let feed = PcmFeed::decode_in(gate, Some(len), "wav", small_window(100_000));
        wait_until(|| feed.full());
        let mut source = feed.source(at(50_000)).unwrap();
        assert_counter(&mut source, 50_000, 100);
        // A seek to what has not arrived: the decoder waits for the download.
        source.try_seek(at(300_000)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(feed.duration() <= at(300_000), "nothing lies ahead there");
        // Back to what is there: it plays meanwhile. Not behind where the playing was before
        // the seek: the window may have let that go while it decoded on.
        source.try_seek(at(60_000)).unwrap();
        assert_counter(&mut source, 60_000, 1000);
        // The download goes on and the decoder gets to the place.
        open.store(u64::MAX, Ordering::Release);
        source.try_seek(at(300_000)).unwrap();
        assert_counter(&mut source, 300_000, 100);
    }

    /// 8-bit mono WAV of `count` samples at 8 kHz that is made as it is read, so that a sound
    /// longer than the old limit costs no memory. Sample `i` is `i % 251`.
    struct Generated {
        count: u64,
        at: u64,
    }

    impl Generated {
        const HEADER: usize = 44;

        fn header(&self) -> [u8; Self::HEADER] {
            let mut header = [0u8; Self::HEADER];
            let mut put =
                |at: usize, bytes: &[u8]| header[at..at + bytes.len()].copy_from_slice(bytes);
            put(0, b"RIFF");
            put(4, &((36 + self.count) as u32).to_le_bytes());
            put(8, b"WAVEfmt ");
            put(16, &16u32.to_le_bytes());
            put(20, &1u16.to_le_bytes());
            put(22, &1u16.to_le_bytes());
            put(24, &8000u32.to_le_bytes());
            put(28, &8000u32.to_le_bytes());
            put(32, &1u16.to_le_bytes());
            put(34, &8u16.to_le_bytes());
            put(36, b"data");
            put(40, &(self.count as u32).to_le_bytes());
            header
        }
    }

    impl Read for Generated {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let total = Self::HEADER as u64 + self.count;
            let n = buf.len().min(total.saturating_sub(self.at) as usize);
            let header = self.header();
            // In runs rather than byte by byte: a test build takes seconds for 64 million.
            let ramp: [u8; 251] = std::array::from_fn(|i| i as u8);
            let mut done = 0;
            while done < n {
                let at = self.at + done as u64;
                let from = match at.checked_sub(Self::HEADER as u64) {
                    None => &header[at as usize..],
                    Some(sample) => &ramp[(sample % 251) as usize..],
                };
                let run = from.len().min(n - done);
                buf[done..done + run].copy_from_slice(&from[..run]);
                done += run;
            }
            self.at += n as u64;
            Ok(n)
        }
    }

    impl Seek for Generated {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            let total = Self::HEADER as u64 + self.count;
            self.at = match pos {
                SeekFrom::Start(at) => at,
                SeekFrom::End(back) => total.saturating_add_signed(back),
                SeekFrom::Current(by) => self.at.saturating_add_signed(by),
            };
            Ok(self.at)
        }
    }

    #[test]
    fn a_sound_longer_than_the_old_limit_plays_where_the_limit_was() {
        // More than MAX_TRACK_SAMPLES: it used to end there, silently.
        let count = MAX_TRACK_SAMPLES as u64 + 2_000_000;
        let len = Generated::HEADER as u64 + count;
        let feed = PcmFeed::decode(Generated { count, at: 0 }, Some(len), "wav");
        let past = MAX_TRACK_SAMPLES + 1_500_000;
        feed.prepare(at(past));
        wait_until(|| feed.format().is_some());
        assert_eq!(feed.length(), Some(SoundLength::Stated(at(count as usize))));
        let mut source = feed.source(at(past)).unwrap();
        for index in past..past + 1000 {
            // 8 bits: the sample comes out as 16 bits, rounded.
            let want = (((index % 251) as f32 - 128.) / 128. * f32::from(i16::MAX)).round() as i16;
            let got = take(&mut source).expect("sound");
            assert!((got - want).abs() <= 1, "sample {index}: {got}, not {want}");
        }
        // The decoder goes on beside the test, so how much it has by now is its affair: up to the
        // window, which is far less than what comes before.
        let (held, start) = (held(&feed), started_at(&feed));
        assert!(held <= WINDOW_SAMPLES + FEED_CHUNK_SAMPLES, "held {held}");
        assert!(start >= past - WINDOW_SAMPLES, "decoded from {start}");
        // The end is where the file ends.
        source.try_seek(at(count as usize + 5)).unwrap();
        assert_eq!(take(&mut source), None);
    }

    #[test]
    fn the_sound_of_a_video_is_decoded_from_where_it_starts_and_seeks() {
        let video = include_bytes!("../../diddy-video/src/fixtures/clip.mp4").to_vec();
        let whole = crate::decode_track(Arc::new(video.clone()), "mp4").unwrap();
        let len = video.len() as u64;
        // A window of 125 ms of the 576 ms.
        let limits = Limits::of(2000, Duration::from_millis(50));
        // The whole file is less than a piece of the decoder: it must not read before it is
        // told where to start, or it may be done with all of it.
        let open = Arc::new(AtomicU64::new(0));
        let gate = Gate {
            bytes: Cursor::new(video),
            open: open.clone(),
        };
        let feed = PcmFeed::decode_in(gate, Some(len), "mp4", limits);
        feed.prepare(Duration::from_millis(400));
        open.store(u64::MAX, Ordering::Release);
        wait_until(|| feed.format().is_some());
        let mut source = feed.source(Duration::from_millis(400)).unwrap();
        // A decoder that starts in the middle is not in the state of one that began at the start.
        let play = |source: &mut FeedSource, count: usize| -> Vec<i16> {
            (0..count).map(|_| take(source).unwrap()).collect()
        };
        crate::track::assert_aligned(&play(&mut source, 1000), &whole.samples[6400..]);
        assert!(started_at(&feed) > 0);
        source.try_seek(Duration::from_millis(100)).unwrap();
        crate::track::assert_aligned(&play(&mut source, 1000), &whole.samples[1600..]);
        // Past the end of what the file says.
        source.try_seek(Duration::from_secs(10)).unwrap();
        assert_eq!(take(&mut source), None);
    }

    /// x265 writes a video configuration of over 2 KiB, which symphonia refused with the
    /// whole file (#1215). The header of one file comes first, as a download is played; the
    /// other's after the samples.
    #[test]
    fn a_video_from_x265_has_its_sound() {
        for video in [
            include_bytes!("fixtures/x265-header-first.mp4").as_slice(),
            include_bytes!("fixtures/x265.mp4"),
        ] {
            let whole = crate::decode_track(Arc::new(video.to_vec()), "mp4").expect("whole file");
            assert!(
                whole
                    .samples
                    .iter()
                    .any(|&sample| sample.unsigned_abs() > 1000)
            );
            let clip = crate::decode::decode(video.to_vec(), "mp4").expect("clip");
            assert!(!clip.samples.is_empty());
            let len = video.len() as u64;
            let feed = PcmFeed::decode(Cursor::new(video.to_vec()), Some(len), "mp4");
            wait_until(|| feed.format().is_some());
            let mut source = feed.source(Duration::ZERO).expect("source");
            let played: Vec<i16> = (0..1000)
                .map(|_| take(&mut source).expect("sound"))
                .collect();
            crate::track::assert_aligned(&played, &whole.samples[..1000]);
        }
    }

    #[test]
    fn opus_longer_than_the_window_plays_completely_and_seeks() {
        let file = crate::track::rising_tone(6);
        let whole = crate::decode_track(Arc::new(file.clone()), "ogg").unwrap();
        let limits = Limits::of(100_000, Duration::from_secs(2));
        let feed = PcmFeed::decode_in(Cursor::new(file), None, "ogg", limits);
        wait_until(|| feed.format().is_some());
        let mut source = feed.source(Duration::ZERO).unwrap();
        for (index, want) in whole.samples.iter().enumerate() {
            assert_eq!(take(&mut source), Some(*want), "sample {index}");
        }
        assert_eq!(take(&mut source), None);
        assert!(started_at(&feed) > 0, "nothing was let go");
        // Seeking decodes again from shortly before, which comes out close.
        for seconds in [0.0, 1.5, 4.25] {
            let from = (seconds * 48_000.0) as usize;
            source.try_seek(Duration::from_secs_f64(seconds)).unwrap();
            let got: Vec<i16> = (0..4800).map(|_| take(&mut source).unwrap()).collect();
            crate::track::assert_aligned(&got, &whole.samples[from..from + 4800]);
        }
        assert_eq!(
            feed.length(),
            Some(SoundLength::Exact(Duration::from_secs(6)))
        );
    }
}
