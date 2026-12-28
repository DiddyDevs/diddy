//! Playing a received audio file or voice message: decoding to 16-bit PCM and
//! a handle to the one track that plays at a time.
//!
//! Decoding is pure (bytes in, samples out) and runs off the UI thread. The
//! playing track lives on the audio thread; the [`TrackHandle`] only talks to
//! its sink, so asking for the position never waits for that thread.

use std::io::{Cursor, ErrorKind, Read, Seek};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use opus_pure::{MAX_PACKET_SAMPLES, OggOpusReader, OggPacket, OpusDecoder, Trim};
use rodio::Player;
use rodio::source::SeekError;
use symphonia::core::codecs::audio::{AudioDecoder as SymphoniaDecoder, CODEC_ID_NULL_AUDIO};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet as SymphoniaPacket;
use symphonia::core::units::Time;
use symphonia::default::{get_codecs, get_probe};

use crate::decode::check_format;

/// Longest track that [`decode_track`] decodes, and how much of a file
/// whose header does not say how long it is stays decoded while it plays (#816), as samples
/// over all channels: about 12 minutes of 44.1 kHz stereo, 128 MB in memory.
pub const MAX_TRACK_SAMPLES: usize = 64 * 1024 * 1024;
/// Opus is always decoded at this rate.
const OPUS_RATE: u32 = 48_000;

/// A decoded track: interleaved 16-bit samples.
#[derive(Clone, Debug)]
pub struct TrackPcm {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Arc<Vec<i16>>,
}

impl TrackPcm {
    pub fn duration(&self) -> Duration {
        let frames = self.samples.len() as u64 / u64::from(self.channels.max(1));
        Duration::from_micros(frames * 1_000_000 / u64::from(self.sample_rate.max(1)))
    }
}

/// `f32` in -1..1 to 16 bits; anything else is clamped.
pub(crate) fn to_i16(sample: f32) -> i16 {
    if sample.is_finite() {
        (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
    } else {
        0
    }
}

/// Where a decoder puts its samples: the rate and channels, then a piece of
/// interleaved samples. An error stops decoding.
pub(crate) type Output<'a> = &'a mut dyn FnMut(u32, u16, Vec<i16>) -> Result<()>;

/// Decodes a whole file. `extension` (`ogg`, `m4a`, `mp3`, …) only helps to
/// find the format; the content decides. Ogg Opus, the format of voice
/// messages, is tried first, then everything symphonia reads.
pub fn decode_track(bytes: Arc<Vec<u8>>, extension: &str) -> Result<TrackPcm> {
    if bytes.starts_with(b"OggS") {
        match collect(|out| drain(&mut OpusPackets::new(Cursor::new(bytes.as_slice()))?, out)) {
            Ok(track) => return Ok(track),
            // An Ogg file of another codec (Vorbis, FLAC) goes on below.
            Err(error) => tracing::debug!(%error, "not an Ogg Opus file"),
        }
    }
    collect(|out| decode_symphonia(Box::new(Cursor::new(SharedBytes(bytes))), extension, out))
}

/// Runs `decode` and keeps all it puts out.
fn collect(decode: impl FnOnce(Output<'_>) -> Result<()>) -> Result<TrackPcm> {
    let mut format = None;
    let mut samples: Vec<i16> = Vec::new();
    decode(&mut |rate, channels, piece| {
        ensure!(
            *format.get_or_insert((rate, channels)) == (rate, channels),
            "the sample rate or channels change within the audio"
        );
        ensure!(
            samples.len() + piece.len() <= MAX_TRACK_SAMPLES,
            "this audio is too long to play here"
        );
        samples.extend_from_slice(&piece);
        Ok(())
    })?;
    let Some((sample_rate, channels)) = format else {
        bail!("the audio has no samples");
    };
    ensure!(!samples.is_empty(), "the audio has no samples");
    Ok(TrackPcm {
        sample_rate,
        channels,
        samples: samples.into(),
    })
}

/// A piece of decoded sound, as the decoders hand it out.
pub(crate) struct Packet {
    pub(crate) rate: u32,
    pub(crate) channels: u16,
    pub(crate) samples: Vec<i16>,
}

/// Where a seek ended up.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Seeked {
    /// The next packet begins at the frame sought.
    Ready,
    /// The sound ends before it, at this frame.
    End(u64),
}

/// A decoder that is asked for one packet at a time and can go to another place. Positions are
/// frames (samples of one channel).
pub(crate) trait Packets {
    /// The next packet; `None` at the end of the file.
    fn next(&mut self) -> Result<Option<Packet>>;

    /// Goes to `frame`: the next packet begins exactly there.
    fn seek(&mut self, frame: u64) -> Result<Seeked>;

    /// Where the next packet begins; at the end of the file, where the sound ends.
    fn position(&self) -> u64;

    /// How long the file says the sound is.
    fn length(&self) -> Option<Duration>;
}

/// How much sound before a place is decoded and thrown away after a seek, to bring the decoder
/// into the state it is in there (the bit reservoir of MP3, the overlap of AAC, Opus).
const PRE_ROLL: Duration = Duration::from_millis(200);
/// A packet that begins later than the place sought to is preceded by silence of at most this
/// many seconds; if it is later than that, the sound is taken to begin at the place.
const MAX_GAP_SECONDS: u64 = 10;

fn pre_roll_frames(rate: u32) -> u64 {
    PRE_ROLL.as_millis() as u64 * u64::from(rate) / 1000
}

/// What is left of the packet that begins at frame `at` after a seek to frame `target`: nothing
/// before the target, and silence for a short gap after it. `None` if the packet lies before it.
fn from_target(
    target: u64,
    at: u64,
    rate: u32,
    channels: usize,
    mut samples: Vec<i16>,
) -> Option<Vec<i16>> {
    let frames = (samples.len() / channels.max(1)) as u64;
    if at + frames <= target {
        return None;
    }
    if at < target {
        samples.drain(..(target - at) as usize * channels);
        return Some(samples);
    }
    let gap = at - target;
    if gap == 0 || gap > u64::from(rate) * MAX_GAP_SECONDS {
        return Some(samples);
    }
    let mut filled = vec![0; gap as usize * channels];
    filled.extend_from_slice(&samples);
    Some(filled)
}

/// Gives everything that `packets` decodes to `out`.
pub(crate) fn drain(packets: &mut dyn Packets, out: Output<'_>) -> Result<()> {
    while let Some(packet) = packets.next()? {
        out(packet.rate, packet.channels, packet.samples)?;
    }
    Ok(())
}

/// Ogg Opus, decoded at 48 kHz.
pub(crate) struct OpusPackets<R: Read + Seek> {
    reader: OggOpusReader<R>,
    decoder: OpusDecoder,
    trim: Trim,
    channels: usize,
    block: Vec<f32>,
    /// Where the sound of the next packet begins.
    position: u64,
    /// A packet that was read to find the place of a seek.
    pending: Option<OggPacket>,
    /// After a seek: where the sound is to begin.
    target: Option<u64>,
}

impl<R: Read + Seek> OpusPackets<R> {
    pub(crate) fn new(source: R) -> Result<Self> {
        let reader = OggOpusReader::new(source)?;
        let channels = usize::from(reader.head().channel_count);
        ensure!(
            (1..=2).contains(&channels),
            "unsupported Opus channel layout"
        );
        Ok(Self {
            decoder: reader.head().decoder(OPUS_RATE as i32)?,
            trim: Trim::new(reader.head(), OPUS_RATE as i32, channels)?,
            reader,
            channels,
            block: vec![0.0f32; MAX_PACKET_SAMPLES * channels],
            position: 0,
            pending: None,
            target: None,
        })
    }
}

impl<R: Read + Seek> Packets for OpusPackets<R> {
    fn next(&mut self) -> Result<Option<Packet>> {
        loop {
            let packet = match self.pending.take() {
                Some(packet) => packet,
                None => match self.reader.read_packet()? {
                    Some(packet) => packet,
                    None => return Ok(None),
                },
            };
            let frames = self
                .decoder
                .decode(&packet.data, MAX_PACKET_SAMPLES, &mut self.block)?;
            let kept = self.trim.keep_range(&packet, frames * self.channels);
            if kept.is_empty() {
                continue;
            }
            let at = self.position;
            self.position += (kept.len() / self.channels) as u64;
            let mut samples: Vec<i16> = self.block[kept].iter().map(|s| to_i16(*s)).collect();
            if let Some(target) = self.target {
                let Some(rest) = from_target(target, at, OPUS_RATE, self.channels, samples) else {
                    continue;
                };
                samples = rest;
                self.target = None;
            }
            return Ok(Some(Packet {
                rate: OPUS_RATE,
                channels: self.channels as u16,
                samples,
            }));
        }
    }

    fn seek(&mut self, frame: u64) -> Result<Seeked> {
        // Ogg Opus has no index: read from the start, and decode only from shortly before the
        // place. Counting the packets (their length is in their first byte) with the trimming of
        // the start and the end gives the exact frame.
        self.reader.rewind()?;
        self.decoder.reset_state()?;
        self.trim = Trim::new(self.reader.head(), OPUS_RATE as i32, self.channels)?;
        self.position = 0;
        self.pending = None;
        self.target = Some(frame);
        let from = frame.saturating_sub(pre_roll_frames(OPUS_RATE));
        // From the start the decoder also takes in the pre-skip, which is there to bring it up.
        if from == 0 {
            return Ok(Seeked::Ready);
        }
        loop {
            let Some(packet) = self.reader.read_packet()? else {
                self.position = self.trim.samples_emitted();
                return Ok(Seeked::End(self.position));
            };
            let before = self.trim.clone();
            let frames = opus_pure::packet::samples_48k(&packet.data)?;
            self.trim.keep_range(&packet, frames * self.channels);
            if self.trim.samples_emitted() > from {
                self.position = before.samples_emitted();
                self.trim = before;
                self.pending = Some(packet);
                return Ok(Seeked::Ready);
            }
        }
    }

    fn position(&self) -> u64 {
        self.position
    }

    fn length(&self) -> Option<Duration> {
        None
    }
}

// Symphonia needs an owned, seekable source. Read the same buffer as the
// video decoder instead of copying the entire file just to get its audio.
struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

pub(crate) fn decode_symphonia(
    source: Box<dyn symphonia::core::io::MediaSource>,
    extension: &str,
    out: Output<'_>,
) -> Result<()> {
    let format = open_symphonia(source, extension)?;
    drain(&mut SymphoniaPackets::new(format, false, None)?, out)
}

/// Reads the header of a file, up to where its samples start.
pub(crate) fn open_symphonia(
    source: Box<dyn symphonia::core::io::MediaSource>,
    extension: &str,
) -> Result<Box<dyn FormatReader>> {
    let streamed = !source.is_seekable();
    let len = source.byte_len();
    let source = crate::mp4::Sound::of(source).context("could not read the sound")?;
    let input = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    if !extension.is_empty() {
        hint.with_extension(extension);
    }
    let format = get_probe()
        .probe(
            &hint,
            input,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .context("this audio format is not supported")?;
    if format.format_info().short_name != "isomp4" {
        return Ok(format);
    }
    // Opening the MP4 reader does not read its fragments. Check the fragment runs
    // before its first packet, and rewind before reading it again.
    let mut input = format.into_inner();
    input.seek(std::io::SeekFrom::Start(0))?;
    crate::mp4::check_source(&mut input, streamed, len, MAX_TRACK_SAMPLES as u64)?;
    input.seek(std::io::SeekFrom::Start(0))?;
    get_probe()
        .probe(
            &hint,
            input,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .context("this audio format is not supported")
}

/// Opens the file again from its start.
pub(crate) type Reopen = Box<dyn FnMut() -> Result<Box<dyn FormatReader>>>;

/// The timestamp of a packet in its timebase units.
fn packet_ts(packet: &SymphoniaPacket) -> u64 {
    u64::try_from(packet.pts.get()).unwrap_or(0)
}

/// The time base of a track and its sample rate: timestamps in frames.
#[derive(Clone, Copy, Debug)]
struct Timeline {
    numer: u32,
    denom: u32,
    rate: u32,
}

impl Timeline {
    /// The frame at a timestamp; the unit of timestamps need not be the sample.
    fn frames(&self, ts: u64) -> u64 {
        let ticks = u128::from(ts) * u128::from(self.numer) * u128::from(self.rate);
        (ticks / u128::from(self.denom)) as u64
    }

    fn time(&self, frame: u64) -> Time {
        Time::try_from_secs_f64(frame as f64 / self.rate as f64).unwrap_or(Time::MAX)
    }
}

/// What a file opened with symphonia needs to be decoded.
struct Opened {
    decoder: Box<dyn SymphoniaDecoder>,
    track_id: u32,
    timeline: Option<Timeline>,
    /// The length of the sound as the header says, in the units of its timestamps.
    ticks: Option<u64>,
}

impl Opened {
    fn new(format: &dyn FormatReader) -> Result<Self> {
        // The first audio track with a codec symphonia knows: in a video (or an M4A
        // with a cover picture) the default track can be the picture's.
        let (track, params) = format
            .tracks()
            .iter()
            .find_map(|track| {
                let params = track.codec_params.as_ref()?.audio()?;
                (params.codec != CODEC_ID_NULL_AUDIO).then_some((track, params))
            })
            .context("no audio track")?;
        let timeline = match (track.time_base, params.sample_rate) {
            (Some(base), Some(rate)) if rate > 0 => Some(Timeline {
                numer: base.numer.get(),
                denom: base.denom.get(),
                rate,
            }),
            _ => None,
        };
        // A fragmented MP4 says 0: its header does not know.
        let ticks = track.num_frames.filter(|ticks| *ticks > 0);
        Ok(Self {
            decoder: get_codecs()
                .make_audio_decoder(params, &Default::default())
                .context("this audio codec is not supported")?,
            track_id: track.id,
            timeline,
            ticks,
        })
    }

    /// The length of the sound in frames, as the header says.
    fn length(&self) -> Option<u64> {
        Some(self.timeline?.frames(self.ticks?))
    }
}

/// A file decoded with symphonia.
pub(crate) struct SymphoniaPackets {
    format: Box<dyn FormatReader>,
    opened: Opened,
    /// Decoded samples of the last packet in interleaved order.
    scratch: Vec<f32>,
    /// Where the sound of the next packet begins.
    position: u64,
    /// A packet that was read to find the place of a seek.
    pending: Option<SymphoniaPacket>,
    /// After a seek: where the sound is to begin.
    target: Option<u64>,
    /// An MP4 has an index, so that symphonia can go to a place in it.
    indexed: bool,
    reopen: Option<Reopen>,
}

impl SymphoniaPackets {
    /// `indexed`: the file is an MP4. Without `reopen` it cannot seek except in an MP4.
    pub(crate) fn new(
        format: Box<dyn FormatReader>,
        indexed: bool,
        reopen: Option<Reopen>,
    ) -> Result<Self> {
        Ok(Self {
            opened: Opened::new(format.as_ref())?,
            format,
            scratch: Vec::new(),
            position: 0,
            pending: None,
            target: None,
            indexed,
            reopen,
        })
    }

    /// The next packet of the sound track; `None` at the end of the file.
    fn read(&mut self) -> Result<Option<SymphoniaPacket>> {
        loop {
            match self.format.next_packet() {
                Ok(Some(packet)) if packet.track_id == self.opened.track_id => {
                    return Ok(Some(packet));
                }
                Ok(Some(_)) => {}
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Goes to a place with the index of an MP4.
    fn seek_indexed(&mut self, from: u64, timeline: Timeline) -> Result<Seeked> {
        let to = SeekTo::Time {
            time: timeline.time(from),
            track_id: Some(self.opened.track_id),
        };
        self.format.seek(SeekMode::Accurate, to)?;
        self.opened.decoder.reset();
        self.set_first(timeline)
    }

    /// Reads from the start, without decoding, up to the place.
    fn seek_linear(&mut self, from: u64) -> Result<Seeked> {
        let reopen = self.reopen.as_mut().context("this audio cannot seek")?;
        self.format = reopen()?;
        let rate = self.opened.timeline.map(|timeline| timeline.rate);
        self.opened = Opened::new(self.format.as_ref())?;
        if let (Some(timeline), Some(rate)) = (&mut self.opened.timeline, rate) {
            timeline.rate = rate;
        }
        self.position = 0;
        let Some(timeline) = self.opened.timeline else {
            // Nothing tells where a packet lies: decode it all and count.
            return Ok(Seeked::Ready);
        };
        loop {
            let Some(packet) = self.read()? else {
                return Ok(Seeked::End(self.position));
            };
            let end = timeline.frames(packet_ts(&packet) + packet.dur.get());
            if end > from {
                self.position = timeline.frames(packet_ts(&packet));
                self.pending = Some(packet);
                return Ok(Seeked::Ready);
            }
            self.position = end;
        }
    }

    /// Takes the first packet after a seek of the index, which tells where the sound is.
    fn set_first(&mut self, timeline: Timeline) -> Result<Seeked> {
        let Some(packet) = self.read()? else {
            return Ok(Seeked::End(self.opened.length().unwrap_or(self.position)));
        };
        self.position = timeline.frames(packet_ts(&packet));
        self.pending = Some(packet);
        Ok(Seeked::Ready)
    }
}

impl Packets for SymphoniaPackets {
    fn next(&mut self) -> Result<Option<Packet>> {
        loop {
            let packet = match self.pending.take() {
                Some(packet) => packet,
                None => match self.read()? {
                    Some(packet) => packet,
                    None => return Ok(None),
                },
            };
            // On the way to a place every packet says where it lies: the first ones after a jump can
            // fail to decode (an MP3 frame needs the ones before it), and must not shift the rest.
            if self.target.is_some()
                && let Some(timeline) = self.opened.timeline
            {
                self.position = timeline.frames(packet_ts(&packet));
            }
            let audio = match self.opened.decoder.decode(&packet) {
                Ok(audio) => audio,
                // A damaged packet is skipped, as players do.
                Err(SymphoniaError::DecodeError(error)) => {
                    tracing::debug!(%error, "skipping a damaged audio packet");
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            // Symphonia panics when copying a packet without frames, which
            // trimming the padding of an MP3 can leave.
            if audio.frames() == 0 {
                continue;
            }
            let rate = audio.spec().rate();
            let channels = audio.spec().channels().count();
            check_format(rate, channels)?;
            // The header of an HE-AAC file can say twice the rate that is decoded. Positions count
            // what is decoded.
            if let Some(timeline) = &mut self.opened.timeline {
                timeline.rate = rate;
            }
            self.scratch.clear();
            audio.copy_to_vec_interleaved::<f32>(&mut self.scratch);
            let at = self.position;
            self.position += (self.scratch.len() / channels) as u64;
            let mut samples: Vec<i16> = self.scratch.iter().map(|s| to_i16(*s)).collect();
            if let Some(target) = self.target {
                let Some(rest) = from_target(target, at, rate, channels, samples) else {
                    continue;
                };
                samples = rest;
                self.target = None;
            }
            return Ok(Some(Packet {
                rate,
                channels: channels as u16,
                samples,
            }));
        }
    }

    fn seek(&mut self, frame: u64) -> Result<Seeked> {
        self.pending = None;
        self.target = Some(frame);
        let rate = self.opened.timeline.map_or(0, |timeline| timeline.rate);
        let from = frame.saturating_sub(pre_roll_frames(rate));
        // symphonia's own seek is only used where the file has an index to go by: an Ogg opened
        // as a stream (which it has to be) panics in it.
        if self.indexed
            && let Some(timeline) = self.opened.timeline
        {
            if let Some(length) = self.opened.length().filter(|length| frame >= *length) {
                return Ok(Seeked::End(length));
            }
            match self.seek_indexed(from, timeline) {
                Ok(seeked) => return Ok(seeked),
                // Another track that is shorter, for one, fails the seek.
                Err(error) => tracing::debug!("seeking by the index failed: {error:#}"),
            }
        }
        self.seek_linear(from)
    }

    fn position(&self) -> u64 {
        self.position
    }

    fn length(&self) -> Option<Duration> {
        let frames = self.opened.length()?;
        let rate = u64::from(self.opened.timeline?.rate);
        Some(Duration::from_secs_f64(frames as f64 / rate as f64))
    }
}

/// The decoded samples as a rodio source that can seek.
pub(crate) struct TrackSource {
    pcm: TrackPcm,
    position: usize,
}

impl TrackSource {
    pub(crate) fn new(pcm: TrackPcm, start: Duration) -> Self {
        let mut source = Self { pcm, position: 0 };
        source.position = source.index_of(start);
        source
    }

    /// Index of the first sample at `time`, on a frame boundary.
    fn index_of(&self, time: Duration) -> usize {
        let channels = usize::from(self.pcm.channels.max(1));
        let frames = (time.as_secs_f64() * f64::from(self.pcm.sample_rate)) as usize;
        (frames.saturating_mul(channels)).min(self.pcm.samples.len())
    }
}

impl Iterator for TrackSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let sample = *self.pcm.samples.get(self.position)?;
        self.position += 1;
        Some(f32::from(sample) / f32::from(i16::MAX))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.pcm.samples.len() - self.position.min(self.pcm.samples.len());
        (left, Some(left))
    }
}

impl rodio::Source for TrackSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        crate::rodio_format(self.pcm.channels, self.pcm.sample_rate).0
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        crate::rodio_format(self.pcm.channels, self.pcm.sample_rate).1
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(self.pcm.duration())
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.position = self.index_of(pos);
        Ok(())
    }
}

/// What was asked of a track. It is kept here, not only in the sink, so that
/// nothing asked while the audio output still opens is lost.
#[derive(Clone, Copy, Default)]
struct Wanted {
    paused: bool,
    stopped: bool,
    /// `None`: the volume the audio thread creates the sink with.
    volume: Option<f32>,
    speed: Option<f32>,
    anchor: Anchor,
}

/// A point in the track and what the sink reports there. The sink counts the
/// time the sound takes at the speed of the moment, from zero at the start of
/// its source and from the point sought to after a seek.
#[derive(Clone, Copy, Default)]
struct Anchor {
    track: Duration,
    sink: Duration,
}

impl Wanted {
    fn speed_factor(&self) -> f64 {
        f64::from(self.speed.unwrap_or(1.0))
    }
}

#[derive(Default)]
struct Shared {
    sink: OnceLock<Player>,
    /// Held while a command reaches the sink and while the sink is attached,
    /// so that the two cannot pass each other.
    wanted: Mutex<Wanted>,
    /// No audio output could be opened.
    unavailable: AtomicBool,
}

/// The track that is playing (or paused, or over). Cheap to clone; every
/// method returns at once. A newer track replaces the older one, which then
/// reports [`TrackHandle::finished`].
#[derive(Clone, Default)]
pub struct TrackHandle(Arc<Shared>);

/// Non-owning handle used by the audio thread to check whether an externally
/// owned background track is still active before closing an idle output stream.
pub(crate) struct WeakTrack(std::sync::Weak<Shared>);

impl WeakTrack {
    pub(crate) fn is_active(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|shared| !TrackHandle(shared).finished())
    }

    pub(crate) fn fail(&self) {
        if let Some(shared) = self.0.upgrade() {
            TrackHandle(shared).fail();
        }
    }
}

impl TrackHandle {
    /// The handle of a track whose source starts at `start`.
    pub(crate) fn starting_at(start: Duration) -> Self {
        let handle = Self::default();
        handle.wanted().anchor.track = start;
        handle
    }

    pub(crate) fn weak(&self) -> WeakTrack {
        WeakTrack(Arc::downgrade(&self.0))
    }

    /// Gives the track its sink and sound. What was asked until now is set
    /// on the sink before the sound is appended, so it holds from the first
    /// sample on.
    pub(crate) fn attach<S>(&self, sink: Player, source: S)
    where
        S: rodio::Source + Send + 'static,
    {
        let wanted = self.wanted();
        if let Some(volume) = wanted.volume {
            sink.set_volume(volume);
        }
        if let Some(speed) = wanted.speed {
            sink.set_speed(speed);
        }
        if wanted.paused {
            sink.pause();
        }
        if !wanted.stopped {
            sink.append(source);
        }
        let _ = self.0.sink.set(sink);
    }

    fn wanted(&self) -> MutexGuard<'_, Wanted> {
        self.0.wanted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a command and passes it on to the sink, if there is one yet.
    fn command(&self, record: impl FnOnce(&mut Wanted), apply: impl FnOnce(&Player)) {
        let mut wanted = self.wanted();
        record(&mut wanted);
        if let Some(sink) = self.0.sink.get() {
            apply(sink);
        }
    }

    pub(crate) fn fail(&self) {
        self.0.unavailable.store(true, Ordering::Release);
    }

    /// The audio thread has not set the track up yet.
    pub fn starting(&self) -> bool {
        self.0.sink.get().is_none() && !self.unavailable() && !self.wanted().stopped
    }

    /// There is no audio output (no device, or another program holds it).
    pub fn unavailable(&self) -> bool {
        self.0.unavailable.load(Ordering::Acquire)
    }

    /// Played to the end, stopped or replaced by another track.
    pub fn finished(&self) -> bool {
        self.unavailable() || self.wanted().stopped || self.0.sink.get().is_some_and(Player::empty)
    }

    /// Paused, or to start paused.
    pub fn paused(&self) -> bool {
        self.wanted().paused
    }

    /// Where in the track the playing is, in track time (the speed is taken
    /// into account).
    pub fn position(&self) -> Duration {
        let wanted = self.wanted();
        let reported = self.0.sink.get().map_or(Duration::ZERO, Player::get_pos);
        let played = reported.saturating_sub(wanted.anchor.sink);
        wanted.anchor.track + played.mul_f64(wanted.speed_factor())
    }

    pub fn pause(&self) {
        self.command(|wanted| wanted.paused = true, Player::pause);
    }

    pub fn resume(&self) {
        self.command(|wanted| wanted.paused = false, Player::play);
    }

    /// Jumps to `position`. Returns whether the track could do it: a track
    /// that is over has to be started again.
    #[cfg(target_family = "wasm")]
    pub fn seek(&self, _: Duration) -> bool {
        // Rodio waits for its audio callback synchronously. Ask the UI to
        // restart at the new position instead on a single-threaded platform.
        false
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn seek(&self, position: Duration) -> bool {
        let Some(sink) = self.0.sink.get().filter(|sink| !sink.empty()) else {
            return false;
        };
        // The sink takes a time at the speed it plays at. Not locked while it
        // is asked: that waits for the output.
        let at_speed = position.div_f64(self.wanted().speed_factor());
        if sink.try_seek(at_speed).is_err() {
            return false;
        }
        self.wanted().anchor = Anchor {
            track: position,
            sink: at_speed,
        };
        true
    }

    pub fn set_speed(&self, speed: f32) {
        let speed = speed.clamp(0.25, 4.0);
        self.command(
            |wanted| wanted.speed = Some(speed),
            |sink| sink.set_speed(speed),
        );
    }

    /// 0.0 to 1.0.
    pub fn set_volume(&self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.command(
            |wanted| wanted.volume = Some(volume),
            |sink| sink.set_volume(volume),
        );
    }

    pub fn stop(&self) {
        self.command(|wanted| wanted.stopped = true, Player::stop);
    }
}

/// Mono Opus of a tone that rises, so that every moment sounds different.
#[cfg(test)]
pub(crate) fn rising_tone(seconds: usize) -> Vec<u8> {
    let mut stream = crate::voice_encode::OggOpusStream::new().expect("encoder");
    let mut phase = 0.0f32;
    let tone: Vec<f32> = (0..48_000 * seconds)
        .map(|i| {
            phase += 0.02 + i as f32 * 1e-7;
            phase.sin() * 0.5
        })
        .collect();
    stream.push(&tone).expect("encodes");
    stream.finish().expect("file")
}

/// Checks that `got` is the sound `want` begins with, close enough (a decoder that started in
/// the middle is not in the same state) and in exactly the same place: moved by a sample it would
/// be further off.
#[cfg(test)]
#[track_caller]
pub(crate) fn assert_aligned(got: &[i16], want: &[i16]) {
    let error = |shift: isize| -> f64 {
        (8..got.len().saturating_sub(8))
            .map(|i| {
                let other = want[(i as isize + shift) as usize];
                (f64::from(got[i]) - f64::from(other)).powi(2)
            })
            .sum()
    };
    let best = (-3..=3).min_by(|a, b| error(*a).total_cmp(&error(*b)));
    assert_eq!(best, Some(0), "the sound is not at the same place");
    let energy: f64 = want[..got.len()]
        .iter()
        .map(|s| f64::from(*s).powi(2))
        .sum();
    assert!(
        error(0) <= energy * 0.05,
        "the sound differs: {} of {energy}",
        error(0)
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PcmFeed;

    fn pcm(frames: usize, channels: u16) -> TrackPcm {
        TrackPcm {
            sample_rate: 1000,
            channels,
            samples: (0..frames * usize::from(channels))
                .map(|i| i as i16)
                .collect::<Vec<_>>()
                .into(),
        }
    }

    #[test]
    fn duration_follows_frames_and_rate() {
        assert_eq!(pcm(2500, 2).duration(), Duration::from_millis(2500));
        assert_eq!(pcm(0, 1).duration(), Duration::ZERO);
    }

    #[test]
    fn source_starts_and_seeks_on_frame_boundaries() {
        use rodio::Source as _;
        let mut source = TrackSource::new(pcm(100, 2), Duration::from_millis(10));
        // 10 frames in, two samples per frame.
        assert_eq!(source.next(), Some(20. / f32::from(i16::MAX)));
        source.try_seek(Duration::from_millis(50)).expect("seeks");
        assert_eq!(source.next(), Some(100. / f32::from(i16::MAX)));
        // Past the end it saturates and ends.
        source.try_seek(Duration::from_secs(60)).expect("seeks");
        assert_eq!(source.next(), None);
        assert_eq!(source.total_duration(), Some(Duration::from_millis(100)));
    }

    /// The sound of a message (a file or a voice message) and of a video
    /// comes from a feed, a preview or backdrop from decoded samples.
    fn sources() -> Vec<Box<dyn rodio::Source + Send>> {
        let feed = PcmFeed::default();
        feed.push(1000, 1, vec![i16::MAX; 1000]).expect("pushes");
        let loud = TrackPcm {
            sample_rate: 1000,
            channels: 1,
            samples: vec![i16::MAX; 1000].into(),
        };
        vec![
            Box::new(feed.source(Duration::ZERO).expect("has a format")),
            Box::new(TrackSource::new(loud, Duration::ZERO)),
        ]
    }

    /// The next samples the device would get.
    fn heard(output: &mut impl Iterator<Item = f32>) -> f32 {
        output
            .take(50)
            .fold(0.0, |loudest, sample| loudest.max(sample.abs()))
    }

    #[test]
    fn what_is_asked_while_the_output_opens_holds_from_the_first_sample() {
        for source in sources() {
            let handle = TrackHandle::default();
            handle.set_volume(0.0);
            handle.pause();
            assert!(handle.starting() && handle.paused());

            let (sink, mut output) = Player::new();
            handle.attach(sink, source);
            assert!(handle.paused());
            assert_eq!(heard(&mut output), 0.0);
            // Resumed, it is still muted.
            handle.resume();
            assert_eq!(heard(&mut output), 0.0);
            handle.set_volume(1.0);
            assert!(heard(&mut output) > 0.9);
        }
    }

    #[test]
    fn the_latest_choice_made_during_startup_counts() {
        for source in sources() {
            let handle = TrackHandle::default();
            handle.pause();
            handle.set_volume(0.0);
            handle.resume();
            handle.set_volume(0.5);

            let (sink, mut output) = Player::new();
            handle.attach(sink, source);
            assert!(!handle.paused());
            let loudest = heard(&mut output);
            assert!((0.45..0.55).contains(&loudest), "{loudest}");
        }
    }

    #[test]
    fn the_same_commands_work_once_the_sink_is_attached() {
        for source in sources() {
            let handle = TrackHandle::default();
            let (sink, mut output) = Player::new();
            handle.attach(sink, source);
            assert!(heard(&mut output) > 0.9);
            // The sink looks for new commands every 5 ms of sound.
            handle.set_volume(0.0);
            heard(&mut output);
            assert_eq!(heard(&mut output), 0.0);
            handle.set_volume(1.0);
            handle.pause();
            heard(&mut output);
            assert_eq!(heard(&mut output), 0.0);
        }
    }

    #[test]
    fn a_track_stopped_during_startup_never_sounds() {
        for source in sources() {
            let handle = TrackHandle::default();
            handle.stop();
            assert!(handle.finished() && !handle.starting());

            let (sink, mut output) = Player::new();
            handle.attach(sink, source);
            assert!(handle.finished());
            assert_eq!(heard(&mut output), 0.0);
        }
    }

    /// Ten seconds of mono sound at 1000 Hz, each sample its own index, from
    /// `start`: as a feed and as decoded samples.
    fn ramps(start: Duration) -> Vec<Box<dyn rodio::Source + Send>> {
        let feed = PcmFeed::default();
        feed.push(1000, 1, (0..10_000).collect()).expect("pushes");
        vec![
            Box::new(feed.source(start).expect("has a format")),
            Box::new(TrackSource::new(pcm(10_000, 1), start)),
        ]
    }

    #[track_caller]
    fn assert_near(position: Duration, millis: u64) {
        let off = position.abs_diff(Duration::from_millis(millis));
        assert!(
            off < Duration::from_millis(100),
            "{position:?}, not {millis} ms"
        );
    }

    /// Lets the device take `count` samples.
    fn play(output: &mut impl Iterator<Item = f32>, count: usize) {
        output.take(count).for_each(drop);
    }

    /// Seeks while the device goes on taking samples, which a seek waits for.
    fn seek(handle: &TrackHandle, output: &mut impl Iterator<Item = f32>, to: Duration) -> bool {
        let seeking = std::thread::spawn({
            let handle = handle.clone();
            move || handle.seek(to)
        });
        while !seeking.is_finished() {
            play(output, 1);
            std::thread::sleep(Duration::from_millis(1));
        }
        seeking.join().expect("seeks")
    }

    #[test]
    fn the_position_counts_from_where_the_track_started() {
        let start = Duration::from_secs(3);
        for source in ramps(start) {
            let handle = TrackHandle::starting_at(start);
            assert_near(handle.position(), 3000);
            let (sink, mut output) = Player::new();
            handle.attach(sink, source);
            play(&mut output, 1000);
            assert_near(handle.position(), 4000);
        }
    }

    #[test]
    fn position_and_seeking_are_in_track_time_at_any_speed() {
        for source in ramps(Duration::ZERO) {
            let handle = TrackHandle::default();
            let (sink, mut output) = Player::new();
            handle.attach(sink, source);
            play(&mut output, 1000);
            assert_near(handle.position(), 1000);

            // Faster from here on: what was played stays played.
            handle.set_speed(2.0);
            play(&mut output, 100);
            assert_near(handle.position(), 1100);

            assert!(seek(&handle, &mut output, Duration::from_secs(8)));
            assert_near(handle.position(), 8000);
            let heard = output.next().expect("sound") * f32::from(i16::MAX);
            assert!((7900.0..8100.0).contains(&heard), "sample {heard}");
            play(&mut output, 500);
            assert_near(handle.position(), 8500);

            handle.set_speed(0.5);
            assert!(seek(&handle, &mut output, Duration::from_secs(2)));
            play(&mut output, 500);
            assert_near(handle.position(), 2500);
        }
    }

    #[test]
    fn samples_are_clamped_to_16_bits() {
        assert_eq!(to_i16(2.0), i16::MAX);
        assert_eq!(to_i16(-2.0), -i16::MAX);
        assert_eq!(to_i16(f32::NAN), 0);
        assert_eq!(to_i16(0.0), 0);
    }

    #[test]
    fn a_voice_message_decodes_with_its_length() {
        let mut stream = crate::voice_encode::OggOpusStream::new().expect("encoder");
        let tone: Vec<f32> = (0..48_000 * 2)
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        stream.push(&tone).expect("encodes");
        let file = stream.finish().expect("file");
        let track = decode_track(Arc::new(file), "ogg").expect("decodes");
        assert_eq!((track.sample_rate, track.channels), (48_000, 1));
        assert_eq!(track.samples.len(), 48_000 * 2);
        assert!(track.samples.iter().any(|s| s.abs() > 1000));
        assert_eq!(track.duration(), Duration::from_secs(2));
    }

    #[test]
    fn the_sound_of_a_video_decodes() {
        // H.264 and AAC; the picture track comes first and is skipped.
        let video = include_bytes!("../../diddy-video/src/fixtures/clip.mp4");
        let track = decode_track(Arc::new(video.to_vec()), "mp4").expect("decodes");
        assert_eq!((track.sample_rate, track.channels), (16_000, 1));
        let length = track.duration();
        assert!(
            length >= Duration::from_millis(450) && length <= Duration::from_millis(600),
            "{length:?}"
        );
    }

    #[test]
    fn the_sound_of_an_h265_video_decodes() {
        // Its picture track is one the reader of the sound does not know.
        let video = include_bytes!("../../diddy-video/src/fixtures/hevc.mp4");
        let track = decode_track(Arc::new(video.to_vec()), "mp4").expect("decodes");
        assert_eq!((track.sample_rate, track.channels), (44_100, 1));
        let length = track.duration();
        assert!(
            length >= Duration::from_millis(2300) && length <= Duration::from_millis(2500),
            "{length:?}"
        );
    }

    #[test]
    fn audio_reader_and_pcm_clones_share_their_buffers() {
        let bytes = Arc::new(vec![1, 2, 3]);
        let reader = SharedBytes(bytes.clone());
        assert_eq!(reader.as_ref().as_ptr(), bytes.as_ptr());
        let track = pcm(100, 2);
        assert!(Arc::ptr_eq(&track.samples, &track.clone().samples));
    }

    #[test]
    fn garbage_is_not_audio() {
        assert!(decode_track(Arc::new(b"definitely not audio".to_vec()), "mp3").is_err());
        assert!(decode_track(Arc::new(b"OggS garbage".to_vec()), "ogg").is_err());
    }

    #[test]
    fn a_handle_without_a_sink_is_idle() {
        let handle = TrackHandle::default();
        assert!(handle.starting());
        assert!(!handle.finished());
        assert_eq!(handle.position(), Duration::ZERO);
        assert!(!handle.seek(Duration::from_secs(1)));
        handle.fail();
        assert!(handle.finished());
        assert!(!handle.starting());
    }

    /// The sound that a decoder gives from where it was told to seek to, to its end.
    fn rest(packets: &mut impl Packets) -> Vec<i16> {
        let mut samples = Vec::new();
        while let Some(packet) = packets.next().expect("decodes") {
            samples.extend_from_slice(&packet.samples);
        }
        samples
    }

    #[test]
    fn opus_seeks_to_the_frame_asked_for() {
        let file = rising_tone(3);
        let whole = decode_track(Arc::new(file.clone()), "ogg").expect("decodes");
        let mut packets = OpusPackets::new(Cursor::new(file)).expect("opens");
        assert_eq!(packets.length(), None);
        for frame in [0, 1, 960, 47_999, 48_000, 100_000, 143_000] {
            assert_eq!(packets.seek(frame as u64).expect("seeks"), Seeked::Ready);
            let from = frame.min(whole.samples.len());
            let got = rest(&mut packets);
            assert_eq!(got.len(), whole.samples.len() - from, "from {frame}");
            assert_aligned(&got[..4800.min(got.len())], &whole.samples[from..]);
        }
        // Just past the end there is nothing to decode but the position says where it ends.
        let end = whole.samples.len() as u64;
        assert_eq!(packets.seek(end + 100).expect("seeks"), Seeked::Ready);
        assert!(rest(&mut packets).is_empty());
        assert_eq!(packets.position(), end);
        // Further, nothing is decoded at all.
        assert_eq!(
            packets.seek(end + 100_000).expect("seeks"),
            Seeked::End(end)
        );
        assert!(rest(&mut packets).is_empty());
        // And back again.
        assert_eq!(packets.seek(10).expect("seeks"), Seeked::Ready);
        assert_eq!(rest(&mut packets).len(), whole.samples.len() - 10);
    }

    fn clip() -> Arc<Vec<u8>> {
        let video = include_bytes!("../../diddy-video/src/fixtures/clip.mp4");
        Arc::new(video.to_vec())
    }

    fn clip_packets(indexed: bool) -> SymphoniaPackets {
        let bytes = clip();
        let open = move || open_symphonia(Box::new(Cursor::new(SharedBytes(bytes.clone()))), "mp4");
        let reopen: Reopen = Box::new(open.clone());
        SymphoniaPackets::new(open().expect("opens"), indexed, Some(reopen)).expect("has sound")
    }

    #[test]
    fn an_mp4_seeks_by_its_index_and_by_reading() {
        let whole = decode_track(clip(), "mp4").expect("decodes");
        for indexed in [true, false] {
            let mut packets = clip_packets(indexed);
            let length = packets.opened.length().expect("the header says");
            assert!(
                length.abs_diff(whole.samples.len() as u64) < 2048,
                "{length}"
            );
            for frame in [0, 1, 1500, 4000, 6000, length as usize - 10] {
                assert_eq!(packets.seek(frame as u64).expect("seeks"), Seeked::Ready);
                let got = rest(&mut packets);
                assert_eq!(got.len(), whole.samples.len() - frame, "from {frame}");
                assert_aligned(&got, &whole.samples[frame..]);
            }
            // Past the end: where the timestamps of the file say it is, which is not where the
            // last packet ends: it decodes to its whole length, padding included.
            let end = packets.seek(1_000_000).expect("seeks");
            assert_eq!(end, Seeked::End(length));
        }
    }

    #[test]
    fn a_seek_cuts_what_lies_before_and_fills_a_short_gap() {
        let samples = || vec![1, 2, 3, 4, 5, 6];
        // Stereo: three frames.
        assert_eq!(from_target(10, 10, 100, 2, samples()), Some(samples()));
        assert_eq!(
            from_target(11, 10, 100, 2, samples()),
            Some(vec![3, 4, 5, 6])
        );
        assert_eq!(from_target(12, 10, 100, 2, samples()), Some(vec![5, 6]));
        assert_eq!(from_target(13, 10, 100, 2, samples()), None);
        assert_eq!(from_target(20, 10, 100, 2, samples()), None);
        // The sound begins later than asked for: silence until then.
        assert_eq!(
            from_target(8, 10, 100, 2, samples()),
            Some(vec![0, 0, 0, 0, 1, 2, 3, 4, 5, 6])
        );
        // Much later: it begins where asked for.
        assert_eq!(from_target(0, 5000, 100, 2, samples()), Some(samples()));
    }

    #[test]
    fn timestamps_become_frames_whatever_their_unit() {
        let timeline = Timeline {
            numer: 1,
            denom: 90_000,
            rate: 48_000,
        };
        assert_eq!(timeline.frames(90_000), 48_000);
        assert_eq!(timeline.frames(1500), 800);
        let samples = Timeline {
            numer: 1,
            denom: 44_100,
            rate: 44_100,
        };
        assert_eq!(samples.frames(123_456), 123_456);
        let time = samples.time(44_100 + 22_050);
        assert_eq!(time.as_secs(), 1);
        assert!((time.as_secs_f64() - 1.5).abs() < 1e-9);
    }
}
