//! Playing a received audio file or voice message: decoding to 16-bit PCM and
//! a handle to the one track that plays at a time.
//!
//! Decoding is pure (bytes in, samples out) and runs off the UI thread. The
//! playing track lives on the audio thread; the [`TrackHandle`] only talks to
//! its sink, so asking for the position never waits for that thread.

use std::io::{Cursor, ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use opus_pure::{MAX_PACKET_SAMPLES, OggOpusReader, Trim};
use rodio::Sink;
use rodio::source::SeekError;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::CODEC_TYPE_NULL;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::probe::Hint;
use symphonia::default::{get_codecs, get_probe};

/// Longest track that is played, as samples over all channels: about 12
/// minutes of 44.1 kHz stereo, 128 MB in memory.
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
        match collect(|out| decode_opus(Cursor::new(bytes.as_slice()), out)) {
            Ok(track) => return Ok(track),
            // An Ogg file of another codec (Vorbis, FLAC) goes on below.
            Err(error) => tracing::debug!(%error, "not an Ogg Opus file"),
        }
    }
    collect(|out| decode_symphonia(Box::new(Cursor::new(SharedBytes(bytes))), extension, out))
}

/// Read the sound of a local background video without buffering the file.
pub fn decode_mp4_audio(file: std::fs::File) -> Result<TrackPcm> {
    collect(|out| decode_symphonia(Box::new(file), "mp4", out))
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

pub(crate) fn decode_opus(source: impl Read, out: Output<'_>) -> Result<()> {
    let mut reader = OggOpusReader::new(source)?;
    let channels = usize::from(reader.head().channel_count);
    ensure!(
        (1..=2).contains(&channels),
        "unsupported Opus channel layout"
    );
    let mut decoder = reader.head().decoder(OPUS_RATE as i32)?;
    let mut trim = Trim::new(reader.head(), OPUS_RATE as i32, channels)?;
    let mut block = vec![0.0f32; MAX_PACKET_SAMPLES * channels];
    for packet in reader.packets() {
        let packet = packet?;
        let frames = decoder.decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)?;
        let kept = trim.keep(&packet, &block[..frames * channels]);
        if !kept.is_empty() {
            out(
                OPUS_RATE,
                channels as u16,
                kept.iter().map(|s| to_i16(*s)).collect(),
            )?;
        }
    }
    Ok(())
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
    let input = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if !extension.is_empty() {
        hint.with_extension(extension);
    }
    let options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut format = get_probe()
        .format(&hint, input, &options, &Default::default())
        .context("this audio format is not supported")?
        .format;
    // The first track with a codec symphonia knows: in a video (or an M4A
    // with a cover picture) the default track can be the picture's.
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
        .context("no audio track")?;
    let track_id = track.id;
    let mut decoder = get_codecs()
        .make(&track.codec_params, &Default::default())
        .context("this audio codec is not supported")?;
    let mut sample_buf: Option<(symphonia::core::audio::SignalSpec, SampleBuffer<f32>)> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                break;
            }
            Err(error) => return Err(error.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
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
        let spec = *audio.spec();
        ensure!(
            spec.rate > 0 && spec.channels.count() > 0,
            "invalid audio format"
        );
        let needed_samples = audio.frames() * spec.channels.count();
        let buffer = match sample_buf.as_mut() {
            Some((prev_spec, buf)) if *prev_spec == spec && buf.capacity() >= needed_samples => buf,
            _ => {
                let buf = SampleBuffer::<f32>::new(audio.frames() as u64, spec);
                &mut sample_buf.insert((spec, buf)).1
            }
        };
        buffer.copy_interleaved_ref(audio);
        out(
            spec.rate,
            spec.channels.count() as u16,
            buffer.samples().iter().map(|s| to_i16(*s)).collect(),
        )?;
    }
    Ok(())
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
        self.pcm.channels
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.pcm.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(self.pcm.duration())
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.position = self.index_of(pos);
        Ok(())
    }
}

#[derive(Default)]
struct Shared {
    sink: OnceLock<Sink>,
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
}

impl TrackHandle {
    pub(crate) fn weak(&self) -> WeakTrack {
        WeakTrack(Arc::downgrade(&self.0))
    }

    pub(crate) fn attach(&self, sink: Sink) {
        let _ = self.0.sink.set(sink);
    }

    pub(crate) fn fail(&self) {
        self.0.unavailable.store(true, Ordering::Release);
    }

    /// The audio thread has not set the track up yet.
    pub fn starting(&self) -> bool {
        self.0.sink.get().is_none() && !self.unavailable()
    }

    /// There is no audio output (no device, or another program holds it).
    pub fn unavailable(&self) -> bool {
        self.0.unavailable.load(Ordering::Acquire)
    }

    /// Played to the end, stopped or replaced by another track.
    pub fn finished(&self) -> bool {
        self.unavailable() || self.0.sink.get().is_some_and(Sink::empty)
    }

    pub fn paused(&self) -> bool {
        self.0.sink.get().is_some_and(Sink::is_paused)
    }

    /// Where in the track the playing is, in track time (the speed is taken
    /// into account).
    pub fn position(&self) -> Duration {
        self.0.sink.get().map_or(Duration::ZERO, Sink::get_pos)
    }

    pub fn pause(&self) {
        if let Some(sink) = self.0.sink.get() {
            sink.pause();
        }
    }

    pub fn resume(&self) {
        if let Some(sink) = self.0.sink.get() {
            sink.play();
        }
    }

    /// Jumps to `position`. Returns whether the track could do it: a track
    /// that is over has to be started again.
    pub fn seek(&self, position: Duration) -> bool {
        match self.0.sink.get() {
            Some(sink) if !sink.empty() => sink.try_seek(position).is_ok(),
            _ => false,
        }
    }

    pub fn set_speed(&self, speed: f32) {
        if let Some(sink) = self.0.sink.get() {
            sink.set_speed(speed.clamp(0.25, 4.0));
        }
    }

    /// 0.0 to 1.0.
    pub fn set_volume(&self, volume: f32) {
        if let Some(sink) = self.0.sink.get() {
            sink.set_volume(volume.clamp(0.0, 1.0));
        }
    }

    pub fn stop(&self) {
        if let Some(sink) = self.0.sink.get() {
            sink.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../diddy-video/src/fixtures/clip.mp4"
        );
        let local = decode_mp4_audio(std::fs::File::open(path).unwrap()).unwrap();
        assert_eq!(local.samples, track.samples);
        let length = track.duration();
        assert!(
            length >= Duration::from_millis(450) && length <= Duration::from_millis(600),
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
}
