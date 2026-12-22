//! Playing a received audio file or voice message: decoding to 16-bit PCM and
//! a handle to the one track that plays at a time.
//!
//! Decoding is pure (bytes in, samples out) and runs off the UI thread. The
//! playing track lives on the audio thread; the [`TrackHandle`] only talks to
//! its sink, so asking for the position never waits for that thread.

use std::io::{Cursor, ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use opus_pure::{MAX_PACKET_SAMPLES, OggOpusReader, Trim};
use rodio::Sink;
use rodio::source::SeekError;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::CODEC_TYPE_NULL;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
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
    decode_packets(open_symphonia(source, extension)?, out)
}

/// Reads the header of a file, up to where its samples start.
pub(crate) fn open_symphonia(
    source: Box<dyn symphonia::core::io::MediaSource>,
    extension: &str,
) -> Result<Box<dyn FormatReader>> {
    let input = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if !extension.is_empty() {
        hint.with_extension(extension);
    }
    let options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    Ok(get_probe()
        .format(&hint, input, &options, &Default::default())
        .context("this audio format is not supported")?
        .format)
}

/// Decodes the sound of an opened file to its end.
pub(crate) fn decode_packets(mut format: Box<dyn FormatReader>, out: Output<'_>) -> Result<()> {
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
    sink: OnceLock<Sink>,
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
    pub(crate) fn attach<S>(&self, sink: Sink, source: S)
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
    fn command(&self, record: impl FnOnce(&mut Wanted), apply: impl FnOnce(&Sink)) {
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
        self.unavailable() || self.wanted().stopped || self.0.sink.get().is_some_and(Sink::empty)
    }

    /// Paused, or to start paused.
    pub fn paused(&self) -> bool {
        self.wanted().paused
    }

    /// Where in the track the playing is, in track time (the speed is taken
    /// into account).
    pub fn position(&self) -> Duration {
        let wanted = self.wanted();
        let reported = self.0.sink.get().map_or(Duration::ZERO, Sink::get_pos);
        let played = reported.saturating_sub(wanted.anchor.sink);
        wanted.anchor.track + played.mul_f64(wanted.speed_factor())
    }

    pub fn pause(&self) {
        self.command(|wanted| wanted.paused = true, Sink::pause);
    }

    pub fn resume(&self) {
        self.command(|wanted| wanted.paused = false, Sink::play);
    }

    /// Jumps to `position`. Returns whether the track could do it: a track
    /// that is over has to be started again.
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
        self.command(|wanted| wanted.stopped = true, Sink::stop);
    }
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

            let (sink, mut output) = Sink::new();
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

            let (sink, mut output) = Sink::new();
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
            let (sink, mut output) = Sink::new();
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

            let (sink, mut output) = Sink::new();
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
            let (sink, mut output) = Sink::new();
            handle.attach(sink, source);
            play(&mut output, 1000);
            assert_near(handle.position(), 4000);
        }
    }

    #[test]
    fn position_and_seeking_are_in_track_time_at_any_speed() {
        for source in ramps(Duration::ZERO) {
            let handle = TrackHandle::default();
            let (sink, mut output) = Sink::new();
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
