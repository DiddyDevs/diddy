//! Microphone capture and playback of the other participants.
//!
//! The SDK deals in 48 kHz mono PCM and leaves the sound devices to the host.
//! Capture and playback each run on their own thread because `cpal` streams
//! must stay on the thread that made them on some platforms. libwebrtc's audio
//! processing module (echo cancellation, noise suppression, automatic gain, as
//! chosen in the settings) sits between the two so the call can be used on
//! speakers.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow, bail};
use diddy_audio::{devices, downmix_selected};
use diddy_rtc::media::AudioFrame;
use livekit::webrtc::native::apm::AudioProcessingModule;
use nnnoiseless::DenoiseState;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{self, FromSample, Sample as _, SizedSample};
use rodio::{DeviceSinkBuilder, Source};
use tracing::{debug, warn};

use crate::failure::CallFailure;
use crate::microphone::diagnosis::OpenFailure;
use crate::pcm::{
    self, Chunker, FRAME_SAMPLES, Mixer, Resampler, SAMPLE_RATE, downmix, f32_to_i16, i16_to_f32,
};
use crate::view::{AudioDevices, MediaDevice, VoiceSettings};

/// Echo canceller shared by capture (the near end) and playback (the far end
/// it has to subtract).
#[derive(Clone)]
pub struct Processing {
    chain: Arc<Mutex<Chain>>,
    /// Skip `process_reverse_stream` on the real-time audio output thread
    /// unless echo cancellation is actually enabled.
    echo_cancellation: Arc<std::sync::atomic::AtomicBool>,
    /// Microphone frames in a row that could not be processed.
    failures: Arc<AtomicU32>,
}

/// What runs on the microphone: RNNoise (when "Strong" is chosen), then libwebrtc's module.
///
/// RNNoise runs first because the module does echo cancellation and noise
/// suppression in one pass, so there is no place between them. The echo is still
/// removed afterwards: the denoiser only keeps speech-like sound, and the module
/// subtracts what the speakers played from it.
struct Chain {
    apm: AudioProcessingModule,
    /// Created when "Strong" is switched on, never on the audio thread's frames.
    denoiser: Option<Box<DenoiseState<'static>>>,
    /// RNNoise works on floats in the range of 16-bit samples.
    input: [f32; FRAME_SAMPLES],
    output: [f32; FRAME_SAMPLES],
}

impl Chain {
    fn new(settings: VoiceSettings) -> Self {
        Self {
            apm: module(settings),
            denoiser: settings.processing().denoiser.then(DenoiseState::new),
            input: [0.0; FRAME_SAMPLES],
            output: [0.0; FRAME_SAMPLES],
        }
    }

    /// RNNoise on one frame, in place. Frames of another length are left alone.
    fn denoise(&mut self, frame: &mut [i16]) {
        let Some(denoiser) = self.denoiser.as_mut() else {
            return;
        };
        if frame.len() != FRAME_SAMPLES {
            return;
        }
        pcm::i16_to_pcm_f32(frame, &mut self.input);
        denoiser.process_frame(&mut self.output, &self.input);
        pcm::pcm_f32_to_i16(&self.output, frame);
    }
}

/// So many failures in a row (a second of sound) and the processing counts as
/// broken: the others hear the plain microphone.
const BROKEN_AFTER: u32 = 100;

impl Processing {
    pub fn cancels_echo(&self) -> bool {
        self.echo_cancellation.load(Ordering::Relaxed)
    }

    pub fn new(settings: VoiceSettings) -> Self {
        let aec = settings.processing().echo_cancellation;
        Self {
            chain: Arc::new(Mutex::new(Chain::new(settings))),
            echo_cancellation: Arc::new(std::sync::atomic::AtomicBool::new(aec)),
            failures: Arc::default(),
        }
    }

    /// Whether the microphone has gone unprocessed for a while.
    pub fn failing(&self) -> bool {
        self.failures.load(Ordering::Relaxed) >= BROKEN_AFTER
    }

    /// Switches what runs on the microphone, for capture and playback alike.
    pub fn configure(&self, settings: VoiceSettings) {
        let aec = settings.processing().echo_cancellation;
        let mut chain = self.chain.lock().unwrap_or_else(PoisonError::into_inner);
        // A fresh state when it is turned on, so no old sound leaks into the first frames.
        *chain = Chain::new(settings);
        self.echo_cancellation.store(aec, Ordering::Release);
        self.failures.store(0, Ordering::Relaxed);
    }

    fn near_end(&self, frame: &mut [i16]) {
        let mut chain = self.chain.lock().unwrap_or_else(PoisonError::into_inner);
        chain.denoise(frame);
        if let Err(err) = chain.apm.process_stream(frame, SAMPLE_RATE as i32, 1) {
            debug!("processing microphone audio failed: {err}");
            self.failures.fetch_add(1, Ordering::Relaxed);
        } else {
            self.failures.store(0, Ordering::Relaxed);
        }
    }

    fn far_end(&self, frame: &mut [i16]) {
        if !self.cancels_echo() {
            return;
        }
        let mut chain = self.chain.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(err) = chain
            .apm
            .process_reverse_stream(frame, SAMPLE_RATE as i32, 1)
        {
            debug!("processing playback audio failed: {err}");
        }
    }
}

impl Default for Processing {
    fn default() -> Self {
        Self::new(VoiceSettings::default())
    }
}

fn module(settings: VoiceSettings) -> AudioProcessingModule {
    let config = settings.processing();
    AudioProcessingModule::new(
        config.echo_cancellation,
        config.gain_control,
        config.high_pass_filter,
        config.noise_suppression,
    )
}

fn find_device(
    devices: impl FnOnce() -> Result<Vec<(String, cpal::Device)>>,
    wanted: Option<&str>,
    fallback: Option<cpal::Device>,
    allow_fallback: bool,
) -> Result<Option<cpal::Device>> {
    if let Some(wanted) = wanted {
        let mut devices = devices()?.into_iter();
        if let Some((_, device)) = devices.find(|(name, _)| name == wanted) {
            return Ok(Some(device));
        }
        if !allow_fallback {
            bail!(CallFailure::AudioDeviceGone);
        }
        warn!("audio device {wanted:?} not found, using the default");
    }
    Ok(fallback)
}

/// Microphones and speakers the system offers. A device's ID is its name.
pub fn list_devices() -> Result<AudioDevices> {
    let host = cpal::default_host();
    let names = |devices: Vec<(String, cpal::Device)>| -> Vec<MediaDevice> {
        devices
            .into_iter()
            .map(|(name, _)| MediaDevice {
                id: name.clone(),
                name,
            })
            .collect()
    };
    Ok(AudioDevices {
        inputs: names(devices::inputs(&host).unwrap_or_default()),
        outputs: names(devices::outputs(&host).unwrap_or_default()),
    })
}

/// A running microphone. Dropping it stops the device.
pub struct Capture {
    /// Set whenever the device delivers.
    delivered: Arc<AtomicBool>,
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Starts capturing from `device` (the default when `None`) and sends
    /// 10 ms frames to `frames`. Frames are dropped, not queued, when the
    /// receiver falls behind: late audio is worse than lost audio.
    pub fn start(
        device: Option<&str>,
        processing: Processing,
        frames: async_channel::Sender<AudioFrame>,
        allow_fallback: bool,
    ) -> Result<Self> {
        #[cfg(feature = "test-control")]
        if let Some(path) = test_input() {
            return Self::start_wav(&path, processing, frames);
        }
        let wanted = device.map(str::to_owned);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let delivered = Arc::new(AtomicBool::new(false));
        let in_callback = delivered.clone();
        let thread = std::thread::Builder::new()
            .name("diddy-mic".into())
            .spawn(move || {
                #[cfg(target_os = "ios")]
                let call = diddy_audio::call_capture();
                let stream = open_input(
                    wanted.as_deref(),
                    processing,
                    frames,
                    in_callback,
                    allow_fallback,
                );
                match stream {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(()));
                        // Park until told to stop; the stream lives on this thread.
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(err) => {
                        #[cfg(target_os = "ios")]
                        drop(call);
                        let _ = ready_tx.send(Err(err));
                    }
                }
            })
            .context("could not start the microphone thread")?;
        ready_rx
            .recv()
            .map_err(|_| anyhow!("the microphone thread stopped unexpectedly"))??;
        Ok(Self {
            delivered,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    /// Plays `path` in a loop in place of the microphone, in real time and
    /// through the same processing and channel as the device.
    #[cfg(feature = "test-control")]
    fn start_wav(
        path: &std::path::Path,
        processing: Processing,
        frames: async_channel::Sender<AudioFrame>,
    ) -> Result<Self> {
        use std::time::{Duration, Instant};
        let bytes = std::fs::read(path)
            .with_context(|| format!("could not read the test audio {}", path.display()))?;
        let wav = crate::test_wav::parse(&bytes).context("the test audio is not usable")?;
        let audio = crate::test_wav::to_call_audio(&wav);
        if audio.len() < FRAME_SAMPLES {
            bail!("the test audio is shorter than 10 ms");
        }
        tracing::info!(
            target: "diddy::test_control",
            "microphone replaced by {} ({} Hz, {} ch, {:.1} s), looped",
            path.display(),
            wav.rate,
            wav.channels,
            audio.len() as f64 / f64::from(SAMPLE_RATE)
        );
        let delivered = Arc::new(AtomicBool::new(false));
        let in_thread = delivered.clone();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("diddy-test-mic".into())
            .spawn(move || {
                let start = Instant::now();
                let (mut tick, mut at) = (0_u32, 0_usize);
                loop {
                    let due = start + Duration::from_millis(10) * tick;
                    let wait = due.saturating_duration_since(Instant::now());
                    // Dropping the capture closes the channel.
                    if !matches!(
                        stop_rx.recv_timeout(wait),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                    tick += 1;
                    in_thread.store(true, Ordering::Relaxed);
                    let mut frame = Vec::with_capacity(FRAME_SAMPLES);
                    for _ in 0..FRAME_SAMPLES {
                        frame.push(audio[at]);
                        at = (at + 1) % audio.len();
                    }
                    processing.near_end(&mut frame);
                    let _ = frames.try_send(AudioFrame {
                        data: frame,
                        sample_rate: SAMPLE_RATE,
                        num_channels: 1,
                        samples_per_channel: FRAME_SAMPLES as u32,
                    });
                }
            })
            .context("could not start the test microphone thread")?;
        Ok(Self {
            delivered,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    /// Whether the device has delivered anything, silence included, since
    /// this was last asked.
    pub fn take_delivered(&self) -> bool {
        self.delivered.swap(false, Ordering::Relaxed)
    }
}

/// The WAV file of `DIDDY_TEST_AUDIO_INPUT`, which replaces the microphone.
#[cfg(feature = "test-control")]
pub(crate) fn test_input() -> Option<std::path::PathBuf> {
    std::env::var_os("DIDDY_TEST_AUDIO_INPUT")
        .filter(|path| !path.is_empty())
        .map(Into::into)
}

/// There is no microphone to open.
#[derive(Debug)]
struct NoMicrophone;

impl std::fmt::Display for NoMicrophone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no microphone found")
    }
}

impl std::error::Error for NoMicrophone {}

/// Why [`Capture::start`] failed, on this computer.
pub(crate) fn why_it_failed(err: &anyhow::Error) -> OpenFailure {
    open_failure(err).given_hardware(has_recording_device())
}

/// Whether the computer has anything that records. Only Linux needs asking:
/// elsewhere a missing microphone is reported as such.
fn has_recording_device() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/asound/pcm")
            .is_ok_and(|devices| crate::microphone::diagnosis::lists_capture_device(&devices))
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// What kind of failure [`Capture::start`] returned.
fn open_failure(err: &anyhow::Error) -> OpenFailure {
    // Another program holding the device is as good as it being gone.
    let unavailable = matches!(
        err.downcast_ref::<cpal::Error>().map(cpal::Error::kind),
        Some(cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::DeviceBusy)
    );
    if err.downcast_ref::<NoMicrophone>().is_some() {
        OpenFailure::NoMicrophone
    } else if unavailable {
        OpenFailure::Unavailable
    } else {
        OpenFailure::Other(format!("{err:#}"))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Write mono to one contiguous slice of the interleaved hardware output, or
/// to both stereo channels when no iOS channel map applies.
fn fill_channels(
    mono: &[f32],
    channels: usize,
    target: Option<(usize, usize)>,
    out: &mut Vec<f32>,
) {
    out.clear();
    if let Some((start, len)) = target {
        let end = start.saturating_add(len);
        for &sample in mono {
            for channel in 0..channels {
                out.push(if (start..end).contains(&channel) {
                    sample
                } else {
                    0.0
                });
            }
        }
    } else {
        out.extend(mono.iter().flat_map(|&sample| [sample, sample]));
    }
}

fn channel_width(channels: usize) -> rodio::ChannelCount {
    let width = u16::try_from(channels).unwrap_or(1);
    std::num::NonZeroU16::new(width)
        .unwrap_or_else(|| std::num::NonZeroU16::new(1).expect("one channel is nonzero"))
}

fn call_mapping(route: devices::CallRoute) -> Result<Option<devices::CallChannels>> {
    let channels = route.channels.filter(|channels| channels.valid());
    if route.required && channels.is_none() {
        bail!("The dual-route channel mapping is unavailable.");
    }
    Ok(channels)
}

fn open_input(
    wanted: Option<&str>,
    processing: Processing,
    frames: async_channel::Sender<AudioFrame>,
    delivered: Arc<AtomicBool>,
    allow_fallback: bool,
) -> Result<cpal::Stream> {
    let host = devices::microphone_host()?;
    let device = find_device(
        || devices::inputs(&host).context("no audio input system"),
        wanted,
        host.default_input_device(),
        allow_fallback,
    )?
    .ok_or(NoMicrophone)?;
    let supported = device
        .default_input_config()
        .context("the microphone has no usable format")?;
    let config: cpal::StreamConfig = supported.config();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let mapping = call_mapping(devices::call_route())?;
    if let Some(mapping) = mapping
        && mapping.input_total != channels
    {
        bail!(
            "dual-route microphone has {channels} channels, expected {}",
            mapping.input_total
        );
    }
    let selected = mapping.map(|mapping| mapping.input);

    let mut resampler = Resampler::new(rate, SAMPLE_RATE);
    let mut chunker = Chunker::default();
    let (mut mono, mut resampled) = (Vec::new(), Vec::new());
    let sink = move |samples: &[f32]| {
        delivered.store(true, Ordering::Relaxed);
        mono.clear();
        resampled.clear();
        downmix_selected(samples, channels, selected, &mut mono);
        resampler.process(&mono, &mut resampled);
        chunker.push(&resampled);
        while let Some(mut frame) = chunker.next_frame() {
            processing.near_end(&mut frame);
            let _ = frames.try_send(AudioFrame {
                data: frame,
                sample_rate: SAMPLE_RATE,
                num_channels: 1,
                samples_per_channel: FRAME_SAMPLES as u32,
            });
        }
    };

    let on_error = |err: cpal::Error| {
        if devices::stream_still_runs(err.kind()) {
            debug!("microphone: {err}");
        } else {
            warn!("microphone error: {err}");
        }
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => input_stream::<f32>(&device, config, sink, on_error),
        cpal::SampleFormat::I16 => input_stream::<i16>(&device, config, sink, on_error),
        cpal::SampleFormat::U16 => input_stream::<u16>(&device, config, sink, on_error),
        cpal::SampleFormat::I32 => input_stream::<i32>(&device, config, sink, on_error),
        cpal::SampleFormat::I24 => input_stream::<cpal::I24>(&device, config, sink, on_error),
        cpal::SampleFormat::F64 => input_stream::<f64>(&device, config, sink, on_error),
        other => {
            bail!("unsupported microphone sample format {other:?}")
        }
    }?;
    stream.play().context("could not start the microphone")?;
    Ok(stream)
}

fn input_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut sink: impl FnMut(&[f32]) + Send + 'static,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                scratch.clear();
                scratch.extend(data.iter().map(|&sample| f32::from_sample(sample)));
                sink(&scratch);
            },
            on_error,
            None,
        )
        .context("could not open the microphone")
}

/// Cloneable access to the playback mix for the tasks that receive audio.
#[derive(Clone)]
pub struct PlaybackMix(Arc<Mutex<Mixer>>);

impl PlaybackMix {
    pub(crate) fn push_soundboard(&self, samples: &[f32]) {
        // MatrixRTC member IDs are nonempty. Keep the local clip in its own queue.
        self.lock().push("", samples);
    }

    /// Queues a frame from `member`, converting it to mono 48 kHz.
    pub fn push(&self, member: &str, frame: &AudioFrame, resampler: &mut Resampler) {
        let samples: Vec<f32> = frame.data.iter().copied().map(i16_to_f32).collect();
        let (mut mono, mut resampled) = (Vec::new(), Vec::new());
        downmix(&samples, frame.num_channels.max(1) as usize, &mut mono);
        resampler.process(&mono, &mut resampled);
        self.lock().push(member, &resampled);
    }

    pub fn remove(&self, member: &str) {
        self.lock().remove(member);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Mixer> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
impl PlaybackMix {
    /// A mix no device reads from.
    pub(crate) fn detached() -> Self {
        Self(Arc::new(Mutex::new(Mixer::default())))
    }

    /// Takes the next 10 ms, as the speakers would.
    pub(crate) fn take_frame(&self) -> [f32; FRAME_SAMPLES] {
        let mut frame = [0.0; FRAME_SAMPLES];
        self.lock().mix(&mut frame);
        frame
    }
}

/// The speakers. Dropping it closes the device.
pub struct Playback {
    mix: PlaybackMix,
    /// Set whenever the device asks for sound.
    asked: Arc<AtomicBool>,
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Playback {
    pub fn start(
        device: Option<&str>,
        processing: Processing,
        allow_fallback: bool,
    ) -> Result<Self> {
        let mix = PlaybackMix(Arc::new(Mutex::new(Mixer::default())));
        let wanted = device.map(str::to_owned);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let asked = Arc::new(AtomicBool::new(false));
        let mapping = call_mapping(devices::call_route())?;
        let output_channels = mapping.map_or(2, |mapping| mapping.output_total);
        let target = mapping.map(|mapping| (mapping.output_start, mapping.output_len));
        let source = MixSource::new(mix.clone(), processing, asked.clone())
            .with_channel_map(output_channels, target);
        let thread = std::thread::Builder::new()
            .name("diddy-speakers".into())
            .spawn(move || {
                let stream = open_output(wanted.as_deref(), source, allow_fallback);
                match stream {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                    }
                }
            })
            .context("could not start the playback thread")?;
        ready_rx
            .recv()
            .map_err(|_| anyhow!("the playback thread stopped unexpectedly"))??;
        Ok(Self {
            mix,
            asked,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    pub fn mix(&self) -> PlaybackMix {
        self.mix.clone()
    }

    /// Whether the device has asked for sound since this was last asked. It
    /// does so all the time, also while nobody speaks.
    pub fn take_asked(&self) -> bool {
        self.asked.swap(false, Ordering::Relaxed)
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.mix.lock().set_deafened(deafened);
    }

    /// Plays the whole call at `volume`, 0 to 1, for us only.
    pub fn set_volume(&self, volume: f32) {
        self.mix.lock().set_volume(volume);
    }

    /// Plays `member`'s voice at `gain`, 0 to 1, for us only.
    pub fn set_gain(&self, member: &str, gain: f32) {
        self.mix.lock().set_gain(member, gain);
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn open_output(
    wanted: Option<&str>,
    source: MixSource,
    allow_fallback: bool,
) -> Result<rodio::MixerDeviceSink> {
    let host = cpal::default_host();
    let device = find_device(
        || devices::outputs(&host).context("no audio output system"),
        wanted,
        host.default_output_device(),
        allow_fallback,
    )?
    .context("no speakers found")?;
    let on_error = |err: cpal::Error| {
        if devices::stream_still_runs(err.kind()) {
            debug!("speakers: {err}");
        } else {
            warn!("speaker error: {err}");
        }
    };
    let channels = source.channel_override();
    let mut stream = DeviceSinkBuilder::from_device(device)
        .and_then(|builder| {
            let builder = builder.with_error_callback(on_error);
            match channels {
                Some(channels) => builder.with_channels(channels).open_stream(),
                None => builder.open_sink_or_fallback(),
            }
        })
        .context("could not open the speakers")?;
    stream.log_on_drop(false);
    stream.mixer().add(source);
    Ok(stream)
}

/// Endless hardware-output source that pulls 10 ms of the mix at a time.
struct MixSource {
    mix: PlaybackMix,
    processing: Processing,
    /// See [`Playback::take_asked`].
    asked: Arc<AtomicBool>,
    /// Interleaved hardware output.
    buffer: Vec<f32>,
    position: usize,
    /// Number of interleaved channels in the mixer.
    channels: usize,
    /// Slice of the flattened output channels that receives sound.
    target: Option<(usize, usize)>,
}

impl MixSource {
    fn new(mix: PlaybackMix, processing: Processing, asked: Arc<AtomicBool>) -> Self {
        Self {
            mix,
            processing,
            asked,
            buffer: Vec::new(),
            position: 0,
            channels: 2,
            target: None,
        }
    }

    fn with_channel_map(mut self, channels: usize, target: Option<(usize, usize)>) -> Self {
        self.channels = channels;
        self.target = target;
        self
    }

    fn channel_count(&self) -> rodio::ChannelCount {
        channel_width(self.channels)
    }

    /// Override the device's preferred channel count only for a dual-route map.
    fn channel_override(&self) -> Option<rodio::ChannelCount> {
        self.target.map(|_| self.channel_count())
    }

    fn refill(&mut self) {
        self.asked.store(true, Ordering::Relaxed);
        let mut mono = [0.0_f32; FRAME_SAMPLES];
        self.mix.lock().mix(&mut mono);
        // Meter point (c): the mix the speakers get.
        #[cfg(feature = "test-control")]
        crate::meter::output().record_f32(&mono);
        // The echo canceller needs to know what the speakers play (skip the
        // stack conversion + mutex entirely when echo cancellation is off).
        if self.processing.cancels_echo() {
            let mut reference = [0_i16; FRAME_SAMPLES];
            for (dst, &sample) in reference.iter_mut().zip(&mono) {
                *dst = f32_to_i16(sample);
            }
            self.processing.far_end(&mut reference);
        }
        fill_channels(&mono, self.channels, self.target, &mut self.buffer);
        self.position = 0;
    }
}

impl Iterator for MixSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.position >= self.buffer.len() {
            self.refill();
        }
        let sample = self.buffer[self.position];
        self.position += 1;
        Some(sample)
    }
}

impl Source for MixSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.channel_count()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        const { std::num::NonZeroU32::new(SAMPLE_RATE).unwrap() }
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

/// A resampler for one remote stream: frames normally arrive at 48 kHz, but
/// the SDK does not promise it.
pub fn resampler_for(frame: &AudioFrame) -> Resampler {
    Resampler::new(frame.sample_rate, pcm::SAMPLE_RATE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::NoiseSuppressionLevel;

    fn strong() -> VoiceSettings {
        VoiceSettings {
            noise_suppression_level: NoiseSuppressionLevel::Strong,
            ..VoiceSettings::default()
        }
    }

    #[test]
    fn the_denoiser_runs_over_frames_and_keeps_them_in_range() {
        let processing = Processing::new(strong());
        let mut frame = [0i16; FRAME_SAMPLES];
        for n in 0..20 {
            for (i, sample) in frame.iter_mut().enumerate() {
                // A loud tone with clipping amplitude plus a click every frame.
                let t = (n * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                let tone = (t * 440.0 * std::f32::consts::TAU).sin() * 40_000.0;
                *sample = tone.clamp(-32768.0, 32767.0) as i16;
            }
            frame[100] = i16::MAX;
            processing.near_end(&mut frame);
        }
        assert!(!processing.failing());
        // The loud tone is not speech: RNNoise takes most of it away.
        let level = |frame: &[i16]| frame.iter().map(|&s| i64::from(s).abs()).sum::<i64>();
        assert!(level(&frame) < FRAME_SAMPLES as i64 * 32_767);
    }

    #[test]
    fn the_denoiser_is_only_there_while_strong_is_on() {
        let processing = Processing::new(VoiceSettings::default());
        assert!(processing.chain.lock().unwrap().denoiser.is_none());
        processing.configure(strong());
        assert!(processing.chain.lock().unwrap().denoiser.is_some());
        processing.configure(VoiceSettings {
            noise_suppression: false,
            ..strong()
        });
        assert!(processing.chain.lock().unwrap().denoiser.is_none());
    }

    /// The WAV stand-in delivers real-time 10 ms frames of the file, looped.
    #[cfg(feature = "test-control")]
    #[test]
    fn the_test_wav_is_looped_in_ten_millisecond_frames() {
        let path = std::env::temp_dir().join(format!("diddy-test-mic-{}.wav", std::process::id()));
        let samples: Vec<u8> = (0..FRAME_SAMPLES * 2)
            .flat_map(|_| 5_000_i16.to_le_bytes())
            .collect();
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + samples.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        for field in [16_u32, 0x0001_0001, 48_000, 96_000, 0x0010_0002] {
            wav.extend(field.to_le_bytes());
        }
        wav.extend(b"data");
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(samples);
        std::fs::write(&path, wav).expect("writes the wav");

        let (frames, received) = async_channel::bounded(50);
        let capture = Capture::start_wav(&path, Processing::default(), frames).expect("starts");
        let started = std::time::Instant::now();
        let frames: Vec<_> = (0..4)
            .map(|_| received.recv_blocking().expect("a frame"))
            .collect();
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(20),
            "paced"
        );
        assert!(
            frames
                .iter()
                .all(|f| f.data.len() == FRAME_SAMPLES && f.sample_rate == SAMPLE_RATE)
        );
        assert!(frames.iter().all(|f| f.data.iter().any(|&s| s != 0)));
        assert!(capture.take_delivered());
        drop(capture);
        let _ = std::fs::remove_file(path);
    }

    /// Unplugged speakers ask for nothing any more. The call kept them open and
    /// stayed silent, although others were there.
    #[test]
    fn speakers_that_ask_for_nothing_are_noticed() {
        use crate::microphone::diagnosis::Watchdog;
        use std::time::{Duration, Instant};

        let mix = PlaybackMix(Arc::default());
        let asked = Arc::<AtomicBool>::default();
        let mut device = MixSource::new(mix.clone(), Processing::default(), asked.clone());
        let playback = Playback {
            mix,
            asked,
            stop: None,
            thread: None,
        };
        let start = Instant::now();
        let mut watchdog = Watchdog::new(start);
        let mut reopened = Vec::new();
        for second in 1..=15 {
            let now = start + Duration::from_secs(second);
            if second <= 10 {
                // Nobody speaks, and it still plays.
                assert_eq!(device.next(), Some(0.0));
                device.position = device.buffer.len();
            }
            if playback.take_asked() {
                watchdog.heard(now);
            }
            if watchdog.reopen_due(now) {
                reopened.push(second);
            }
        }
        assert_eq!(reopened, [13]);
    }

    #[test]
    fn dual_route_takes_only_the_selected_microphone_and_silences_other_speakers() {
        let mut mono = Vec::new();
        downmix_selected(
            &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
            4,
            Some(1),
            &mut mono,
        );
        assert_eq!(mono, [2.0, 6.0]);

        let mut fallback = Vec::new();
        downmix_selected(&[1.0, 3.0], 2, Some(9), &mut fallback);
        assert_eq!(fallback, [2.0]);

        let mut output = Vec::new();
        fill_channels(&[0.5_f32, -0.5], 4, Some((2, 2)), &mut output);
        assert_eq!(output, [0.0, 0.0, 0.5, 0.5, 0.0, 0.0, -0.5, -0.5]);
        fill_channels(&[0.5], 2, None, &mut output);
        assert_eq!(output, [0.5, 0.5]);
    }

    #[test]
    fn required_mapping_never_falls_back_to_ordinary_stereo() {
        let mapping = devices::CallChannels {
            input: 1,
            input_total: 3,
            output_start: 2,
            output_len: 2,
            output_total: 4,
        };
        let route = |channels, required| devices::CallRoute { channels, required };
        assert!(call_mapping(route(None, false)).unwrap().is_none());
        assert!(call_mapping(route(None, true)).is_err());
        assert_eq!(
            call_mapping(route(Some(mapping), true)).unwrap(),
            Some(mapping)
        );
        let invalid = devices::CallChannels {
            output_len: 0,
            ..mapping
        };
        assert!(call_mapping(route(Some(invalid), true)).is_err());
    }

    #[test]
    fn open_failures_are_told_apart_through_their_context() {
        let none = anyhow::Error::new(NoMicrophone);
        assert_eq!(open_failure(&none), OpenFailure::NoMicrophone);
        let gone = anyhow::Error::new(cpal::Error::from(cpal::ErrorKind::DeviceNotAvailable))
            .context("could not open the microphone");
        assert_eq!(open_failure(&gone), OpenFailure::Unavailable);
        let odd = anyhow!("access is denied").context("could not open the microphone");
        assert_eq!(
            open_failure(&odd),
            OpenFailure::Other("could not open the microphone: access is denied".to_owned())
        );
    }
}
