use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{self, FromSample, Sample as _, SizedSample};
use tracing::warn;

use crate::AudioFailure;
use crate::devices;
use crate::in_use::{Device, Using};
use crate::voice_encode::{
    LevelMeter, MIME_TYPE, OggOpusStream, Resampler, SAMPLE_RATE, downmix_selected,
};

/// A finished recording.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceRecording {
    /// An Ogg/Opus file.
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub duration: Duration,
    /// Loudness, 0..1, one value per 100 ms.
    pub levels: Vec<f32>,
}

/// Why the microphone was closed before the user sent or discarded the
/// recording. What was recorded until then is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The longest recording is reached.
    Limit,
    /// The microphone failed, with what the system said.
    Microphone(String),
}

/// What the UI shows while recording.
#[derive(Debug, Default)]
struct Progress {
    samples: u64,
    levels: Vec<f32>,
    stopped: Option<Stopped>,
    /// Encoding failed: there is no clip to keep.
    error: Option<String>,
}

enum Message {
    Samples(Vec<f32>),
    Failed(String),
    Finish(Sender<Result<VoiceRecording>>),
    Cancel,
}

/// A running recording. Dropping it discards the recording and closes the
/// microphone; [`VoiceRecorder::stop`] keeps it.
pub struct VoiceRecorder {
    messages: Sender<Message>,
    progress: Arc<Mutex<Progress>>,
    thread: Option<JoinHandle<()>>,
}

impl VoiceRecorder {
    /// Opens `device` (the system default when `None` or when it is gone) and
    /// starts recording; recording stops by itself after `max` or when the
    /// microphone fails: it is closed and what was recorded waits for
    /// [`Self::stop`]. Blocks until the microphone is open, so call it off the
    /// UI thread.
    pub fn start(device: Option<&str>, max: Duration) -> Result<Self> {
        let wanted = device.map(str::to_owned);
        let progress = Arc::new(Mutex::new(Progress::default()));
        let (messages, inbox) = channel();
        let (ready_tx, ready_rx) = channel();
        let thread = {
            let messages = messages.clone();
            let progress = progress.clone();
            std::thread::Builder::new()
                .name("diddy-voice".into())
                .spawn(move || {
                    let using = Using::new(Device::Microphone);
                    let stream = open_input(wanted.as_deref(), messages);
                    match stream {
                        Ok((stream, rate)) => {
                            let _ = ready_tx.send(Ok(()));
                            record(stream, using, rate, max, &inbox, &progress);
                        }
                        Err(err) => {
                            drop(using);
                            let _ = ready_tx.send(Err(err));
                        }
                    }
                })
                .context("could not start the recording thread")?
        };
        ready_rx
            .recv()
            .map_err(|_| anyhow!("the recording thread stopped unexpectedly"))??;
        Ok(Self {
            messages,
            progress,
            thread: Some(thread),
        })
    }

    /// How long the recording is so far.
    pub fn elapsed(&self) -> Duration {
        samples_to_duration(self.lock().samples)
    }

    /// Why the microphone is closed and nothing more is recorded; `None`
    /// while the recording runs.
    pub fn stopped(&self) -> Option<Stopped> {
        self.lock().stopped.clone()
    }

    /// The last `count` loudness levels (0..1), oldest first.
    pub fn recent_levels(&self, count: usize) -> Vec<f32> {
        let progress = self.lock();
        let start = progress.levels.len().saturating_sub(count);
        progress.levels[start..].to_vec()
    }

    /// Stops and returns the encoded recording. Blocks briefly while the
    /// encoder flushes, so call it off the UI thread.
    pub fn stop(mut self) -> Result<VoiceRecording> {
        let (reply, result) = channel();
        self.messages
            .send(Message::Finish(reply))
            .map_err(|_| anyhow!("the recording stopped unexpectedly"))?;
        let recording = result
            .recv()
            .map_err(|_| anyhow!("the recording stopped unexpectedly"))?;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        recording
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for VoiceRecorder {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = self.messages.send(Message::Cancel);
            let _ = thread.join();
        }
    }
}

fn samples_to_duration(samples: u64) -> Duration {
    Duration::from_millis(samples * 1000 / u64::from(SAMPLE_RATE))
}

/// The recording loop: runs until told to finish or cancel. Dropping
/// `microphone` (the input stream) closes the device; that happens as soon as
/// `max` is reached or the device fails, not only at the end.
fn record<M, G>(
    microphone: M,
    using: G,
    rate: u32,
    max: Duration,
    inbox: &Receiver<Message>,
    progress: &Mutex<Progress>,
) {
    let max_samples = max.as_millis() as u64 * u64::from(SAMPLE_RATE) / 1000;
    let mut resampler = Resampler::new(rate, SAMPLE_RATE);
    let mut meter = LevelMeter::default();
    let mut resampled = Vec::new();
    let mut levels = Vec::new();
    let mut encoder = OggOpusStream::new();
    let mut microphone = Some((microphone, using));
    let lock = || progress.lock().unwrap_or_else(PoisonError::into_inner);
    for message in inbox {
        match message {
            Message::Samples(samples) => {
                let Ok(stream) = encoder.as_mut() else {
                    continue;
                };
                let room = max_samples.saturating_sub(stream.samples()) as usize;
                // What was still on its way when the recording stopped.
                if microphone.is_none() || room == 0 {
                    continue;
                }
                resampled.clear();
                levels.clear();
                resampler.process(&samples, &mut resampled);
                resampled.truncate(room);
                meter.push(&resampled, &mut levels);
                let pushed = stream.push(&resampled);
                let full = stream.samples() >= max_samples;
                if full {
                    // Before the UI can see it, so that it never says the
                    // recording has ended while the microphone is still open.
                    drop(microphone.take());
                }
                let mut progress = lock();
                progress.samples = stream.samples();
                progress.levels.extend_from_slice(&levels);
                if full {
                    progress.stopped = Some(Stopped::Limit);
                }
                if let Err(err) = pushed {
                    progress.error = Some(format!("{err:#}"));
                }
            }
            Message::Failed(err) => {
                warn!("microphone error while recording: {err}");
                // A recording that already stopped stays as it is.
                if microphone.take().is_some() {
                    lock().stopped = Some(Stopped::Microphone(err));
                }
            }
            Message::Finish(reply) => {
                drop(microphone);
                let progress = std::mem::take(&mut *lock());
                let result = match (progress.error, encoder) {
                    (Some(err), _) => Err(anyhow!(err).context(AudioFailure::RecordingFailed)),
                    (None, Err(err)) => Err(err),
                    (None, Ok(stream)) => stream.finish().map(|bytes| VoiceRecording {
                        bytes,
                        mime_type: MIME_TYPE.to_owned(),
                        duration: samples_to_duration(progress.samples),
                        levels: progress.levels,
                    }),
                };
                let _ = reply.send(result);
                return;
            }
            Message::Cancel => return,
        }
    }
}

fn find_device(host: &cpal::Host, wanted: Option<&str>) -> Option<cpal::Device> {
    if let Some(wanted) = wanted {
        let found = devices::inputs(host).ok().and_then(|devices| {
            let mut devices = devices.into_iter();
            devices.find_map(|(name, device)| (name == wanted).then_some(device))
        });
        if found.is_some() {
            return found;
        }
        warn!("microphone {wanted:?} not found, recording from the default");
    }
    host.default_input_device()
}

fn capture_channel(route: devices::CallRoute, channels: usize) -> Result<Option<(usize, usize)>> {
    let mapping = route.channels.filter(|mapping| mapping.valid());
    if route.required && mapping.is_none() {
        bail!("The dual-route channel mapping is unavailable.");
    }
    if let Some(mapping) = mapping
        && mapping.input_total != channels
    {
        bail!(
            "dual-route microphone has {channels} channels, expected {}",
            mapping.input_total
        );
    }
    Ok(mapping.map(|mapping| (mapping.input, mapping.input_total)))
}

/// Opens the microphone; returns the stream and its sample rate.
fn open_input(wanted: Option<&str>, messages: Sender<Message>) -> Result<(cpal::Stream, u32)> {
    let host = devices::microphone_host()?;
    let device = find_device(&host, wanted).context(AudioFailure::NoMicrophone)?;
    let supported = device
        .default_input_config()
        .context("the microphone has no usable format")?;
    let config: cpal::StreamConfig = supported.config();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;

    let initial_channel = capture_channel(devices::call_route(), channels)?;
    let errors = messages.clone();
    let sink = move |samples: &[f32]| {
        let current = match capture_channel(devices::call_route(), channels) {
            Ok(channel) => channel,
            Err(err) => {
                let _ = messages.send(Message::Failed(err.to_string()));
                return;
            }
        };
        if current != initial_channel {
            let _ = messages.send(Message::Failed(
                "The microphone route changed while recording.".into(),
            ));
            return;
        }
        let selected = current.map(|(input, _)| input);
        let mut mono = Vec::with_capacity(samples.len() / channels.max(1));
        downmix_selected(samples, channels, selected, &mut mono);
        let _ = messages.send(Message::Samples(mono));
    };
    let on_error = move |err: cpal::Error| {
        if devices::stream_still_runs(err.kind()) {
            tracing::debug!("microphone: {err}");
        } else {
            let _ = errors.send(Message::Failed(err.to_string()));
        }
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => input_stream::<f32>(&device, config, sink, on_error),
        cpal::SampleFormat::I16 => input_stream::<i16>(&device, config, sink, on_error),
        cpal::SampleFormat::U16 => input_stream::<u16>(&device, config, sink, on_error),
        cpal::SampleFormat::I32 => input_stream::<i32>(&device, config, sink, on_error),
        cpal::SampleFormat::I24 => input_stream::<cpal::I24>(&device, config, sink, on_error),
        cpal::SampleFormat::F64 => input_stream::<f64>(&device, config, sink, on_error),
        other => bail!("unsupported microphone sample format {other:?}"),
    }?;
    stream.play().context("could not start the microphone")?;
    Ok((stream, rate))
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use super::*;

    /// Stands in for the input stream: says when it was closed.
    struct Microphone(Arc<AtomicBool>);

    impl Drop for Microphone {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_limit_closes_the_microphone_and_keeps_the_recording() {
        let closed = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(Progress::default()));
        let (messages, inbox) = channel();
        let thread = {
            let microphone = Microphone(closed.clone());
            let progress = progress.clone();
            std::thread::spawn(move || {
                record(
                    microphone,
                    Using::new(Device::Microphone),
                    SAMPLE_RATE,
                    Duration::from_millis(500),
                    &inbox,
                    &progress,
                )
            })
        };
        let second = vec![0.5; SAMPLE_RATE as usize];
        messages.send(Message::Samples(second.clone())).unwrap();
        wait_until_stopped(&progress);
        assert_eq!(progress.lock().unwrap().stopped, Some(Stopped::Limit));
        // Closed at once, while the recording still waits to be sent.
        assert!(closed.load(Ordering::SeqCst));

        assert!(!crate::in_use(Device::Microphone));
        // What arrives after the limit changes nothing, not even an error.
        messages.send(Message::Samples(second)).unwrap();
        messages
            .send(Message::Failed("unplugged".to_owned()))
            .unwrap();
        let (reply, result) = channel();
        messages.send(Message::Finish(reply)).unwrap();
        let recording = result.recv().unwrap().unwrap();
        assert_eq!(recording.duration, Duration::from_millis(500));
        assert_eq!(recording.levels.len(), 5);
        assert!(!recording.bytes.is_empty());
        thread.join().unwrap();
    }

    #[test]
    fn a_failed_microphone_is_closed_at_once_and_the_clip_kept() {
        let closed = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(Progress::default()));
        let (messages, inbox) = channel();
        let thread = {
            let microphone = Microphone(closed.clone());
            let progress = progress.clone();
            std::thread::spawn(move || {
                record(
                    microphone,
                    (),
                    SAMPLE_RATE,
                    Duration::from_secs(10),
                    &inbox,
                    &progress,
                )
            })
        };
        let second = vec![0.5; SAMPLE_RATE as usize];
        messages.send(Message::Samples(second.clone())).unwrap();
        messages
            .send(Message::Failed("unplugged".to_owned()))
            .unwrap();
        wait_until_stopped(&progress);
        assert!(closed.load(Ordering::SeqCst));
        assert_eq!(
            progress.lock().unwrap().stopped,
            Some(Stopped::Microphone("unplugged".to_owned()))
        );

        messages.send(Message::Samples(second)).unwrap();
        let (reply, result) = channel();
        messages.send(Message::Finish(reply)).unwrap();
        let recording = result.recv().unwrap().unwrap();
        assert_eq!(recording.duration, Duration::from_secs(1));
        assert!(!recording.bytes.is_empty());
        thread.join().unwrap();
    }

    fn wait_until_stopped(progress: &Mutex<Progress>) {
        let started = Instant::now();
        while progress.lock().unwrap().stopped.is_none() {
            assert!(started.elapsed() < Duration::from_secs(30), "never stopped");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn capture_keeps_an_unchanged_microphone_and_rejects_a_new_route() {
        let mapping = devices::CallChannels {
            input: 1,
            input_total: 3,
            output_start: 2,
            output_len: 2,
            output_total: 4,
        };
        let route = |channels| devices::CallRoute {
            channels,
            required: true,
        };
        let initial = capture_channel(route(Some(mapping)), 3).unwrap();
        let unrelated_output = devices::CallChannels {
            output_start: 3,
            output_total: 5,
            ..mapping
        };
        assert_eq!(
            capture_channel(route(Some(unrelated_output)), 3).unwrap(),
            initial
        );
        let new_input = devices::CallChannels {
            input: 0,
            ..mapping
        };
        assert_ne!(capture_channel(route(Some(new_input)), 3).unwrap(), initial);
        assert!(capture_channel(route(None), 3).is_err());
        assert!(capture_channel(route(Some(mapping)), 4).is_err());
        let ordinary = devices::CallRoute {
            channels: None,
            required: false,
        };
        assert_eq!(capture_channel(ordinary, 2).unwrap(), None);
    }

    #[test]
    fn durations_come_from_the_sample_count() {
        assert_eq!(samples_to_duration(0), Duration::ZERO);
        assert_eq!(
            samples_to_duration(u64::from(SAMPLE_RATE) * 3 / 2),
            Duration::from_millis(1500)
        );
    }
}
