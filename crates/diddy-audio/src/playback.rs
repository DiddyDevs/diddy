#[cfg(target_family = "wasm")]
use browser::{Receiver, Sender};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
#[cfg(not(target_family = "wasm"))]
use std::sync::mpsc::{self, Receiver, Sender};

#[cfg(target_family = "wasm")]
mod browser {
    use super::{Duration, RecvTimeoutError};
    use futures_util::future::{Either, select};

    pub(super) struct Sender<T>(pub async_channel::Sender<T>);
    impl<T> Clone for Sender<T> {
        fn clone(&self) -> Self {
            Self(self.0.clone())
        }
    }
    impl<T> Sender<T> {
        pub fn send(&self, value: T) -> Result<(), async_channel::TrySendError<T>> {
            self.0.try_send(value)
        }
    }
    pub(super) type Receiver<T> = async_channel::Receiver<T>;
    pub async fn receive<T>(
        rx: &Receiver<T>,
        wait: Option<Duration>,
    ) -> Result<T, RecvTimeoutError> {
        let receive = async { rx.recv().await.map_err(|_| RecvTimeoutError::Disconnected) };
        let Some(wait) = wait else {
            return receive.await;
        };
        let timer = gloo_timers::future::TimeoutFuture::new(wait.as_millis().max(1) as u32);
        match select(std::pin::pin!(receive), timer).await {
            Either::Left((command, _)) => command,
            Either::Right(_) => Err(RecvTimeoutError::Timeout),
        }
    }
}
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(not(target_family = "wasm"))]
use std::thread;
use std::time::Duration;

use rodio::buffer::SamplesBuffer;
use rodio::mixer::{Mixer, MixerSource, mixer};
use rodio::{ChannelCount, DeviceSinkBuilder, MixerDeviceSink, Player, Sample, SampleRate, Source};
use web_time::Instant;

use crate::devices;
use crate::in_use::{Device, Using};
use crate::rodio_format;
use crate::synthesis;
use crate::track::{TrackSource, WeakTrack};
use crate::{
    AppSound, AudioConfig, ClipId, CustomSounds, PcmFeed, Soundboard, TrackHandle, TrackPcm,
};

/// A cloneable handle. Sending commands does not wait on the device or filesystem.
#[derive(Clone)]
pub struct AudioPlayer(Sender<Command>);

#[cfg(target_family = "wasm")]
impl Default for AudioPlayer {
    fn default() -> Self {
        let (tx, rx) = async_channel::unbounded();
        wasm_bindgen_futures::spawn_local(run(rx));
        Self(Sender(tx))
    }
}
#[cfg(not(target_family = "wasm"))]
impl Default for AudioPlayer {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        if let Err(error) = thread::Builder::new()
            .name("diddy-audio".into())
            .spawn(move || futures_executor::block_on(run(receiver)))
        {
            tracing::warn!(%error, "could not start audio thread");
        }
        Self(sender)
    }
}

impl AudioPlayer {
    pub fn set_config(&self, config: AudioConfig) {
        let _ = self.0.send(Command::Configure(config));
    }

    pub fn play(&self, sound: AppSound) {
        let _ = self.0.send(Command::Play(sound));
    }

    pub fn stop(&self, sound: AppSound) {
        let _ = self.0.send(Command::Stop(sound));
    }

    /// Plays `sound` once for the settings, even while it is switched off or
    /// is one that otherwise repeats until stopped.
    pub fn audition(&self, sound: AppSound) {
        let _ = self.0.send(Command::Audition(sound));
    }

    /// Plays the own files of `custom` in place of the built-in sounds.
    pub fn set_custom_sounds(&self, custom: CustomSounds) {
        let _ = self.0.send(Command::CustomSounds(custom));
    }

    /// Reads the own file of `sound` again after it was replaced or reset.
    pub fn reload(&self, sound: AppSound) {
        let _ = self.0.send(Command::Reload(sound));
    }

    /// Plays a received audio file or voice message from `start`, replacing
    /// the track that plays now. The handle is the way to pause, seek and ask
    /// for the position.
    pub fn play_track(&self, pcm: TrackPcm, start: Duration, speed: f32) -> TrackHandle {
        let handle = TrackHandle::starting_at(start);
        handle.set_speed(speed);
        let _ = self.0.send(Command::PlayTrack(handle.clone(), pcm, start));
        handle
    }

    /// Plays sound that is still being decoded as the one message track,
    /// like [`Self::play_track`]. The feed must know its format.
    pub fn play_feed(&self, feed: PcmFeed, start: Duration, speed: f32) -> TrackHandle {
        let handle = TrackHandle::starting_at(start);
        handle.set_speed(speed);
        let _ = self.0.send(Command::PlayFeed(handle.clone(), feed, start));
        handle
    }

    /// Plays a video background independently of message playback and
    /// previews. The view owns the handle, so closing it stops the sound.
    /// The feed must know its format.
    pub fn play_background(&self, feed: PcmFeed, start: Duration, volume: f32) -> TrackHandle {
        let handle = TrackHandle::starting_at(start);
        handle.set_volume(volume);
        let _ = self
            .0
            .send(Command::PlayBackground(handle.clone(), feed, start));
        handle
    }

    /// Plays a sound that is not in the library yet at the app's volume,
    /// replacing the one heard before. A track of a message goes on.
    pub fn play_preview(&self, pcm: TrackPcm) -> TrackHandle {
        let handle = TrackHandle::default();
        let _ = self.0.send(Command::PlayPreview(handle.clone(), pcm));
        handle
    }

    /// Play a clip locally, replacing the currently playing clip.
    pub fn play_clip(&self, soundboard: &Soundboard, id: ClipId) {
        let _ = self.0.send(Command::PlayClip(soundboard.clone(), id));
    }
}

enum Command {
    Configure(AudioConfig),
    Play(AppSound),
    Stop(AppSound),
    Audition(AppSound),
    PlayClip(Soundboard, ClipId),
    CustomSounds(CustomSounds),
    Reload(AppSound),
    PlayTrack(TrackHandle, TrackPcm, Duration),
    PlayFeed(TrackHandle, PcmFeed, Duration),
    PlayPreview(TrackHandle, TrackPcm),
    PlayBackground(TrackHandle, PcmFeed, Duration),
}

struct Output {
    /// Dropping it closes the device. `None` only while it is replaced.
    stream: Option<MixerDeviceSink>,
    sounds: Mixer,
    playing: Arc<Playing>,
    watch: Watch,
    _using: Using,
}

impl Output {
    fn open() -> Option<Self> {
        let using = Using::new(Device::Speakers);
        let stream = open_stream()?;
        let config = stream.config();
        let (sounds, playing) = Playing::new(config.channel_count(), config.sample_rate());
        stream.mixer().add(PlayingSource::new(playing.clone()));
        Some(Self {
            stream: Some(stream),
            sounds,
            playing,
            watch: Watch::new(Instant::now()),
            _using: using,
        })
    }

    fn sink(&self, volume: f32) -> Player {
        let sink = Player::connect_new(&self.sounds);
        sink.set_volume(volume);
        sink
    }

    /// Goes on with everything that plays on the device that is the default
    /// now. Returns whether there is one.
    fn reopen(&mut self) -> bool {
        tracing::info!("the audio output is gone, opening it again");
        // Release the old one first: some systems allow only one.
        self.stream = None;
        self.stream = open_stream();
        let Some(stream) = &self.stream else {
            return false;
        };
        stream.mixer().add(PlayingSource::new(self.playing.clone()));
        self.watch = Watch::new(Instant::now());
        true
    }
}

fn open_stream() -> Option<MixerDeviceSink> {
    let on_error = |error: rodio::cpal::Error| {
        if devices::stream_still_runs(error.kind()) {
            tracing::debug!(%error, "audio output");
        } else {
            tracing::warn!(%error, "audio output");
        }
    };
    let mut stream = match DeviceSinkBuilder::from_default_device().and_then(|builder| {
        builder
            .with_error_callback(on_error)
            .open_sink_or_fallback()
    }) {
        Ok(stream) => stream,
        Err(error) => {
            tracing::warn!(%error, "audio output unavailable");
            return None;
        }
    };
    stream.log_on_drop(false);
    Some(stream)
}

/// Everything that plays. It is not part of the device's stream, so when the
/// device is unplugged the sound goes on where it was on the next one.
struct Playing {
    source: Mutex<MixerSource>,
    /// Set whenever the device asks for sound.
    asked: AtomicBool,
}

impl Playing {
    fn new(channels: ChannelCount, sample_rate: SampleRate) -> (Mixer, Arc<Self>) {
        let (sounds, source) = mixer(channels, sample_rate);
        let playing = Self {
            source: Mutex::new(source),
            asked: AtomicBool::new(false),
        };
        (sounds, Arc::new(playing))
    }
}

/// How much [`PlayingSource`] takes at a time, per channel.
const PIECE: usize = 64;

/// Endless source for one device: what plays, or silence.
struct PlayingSource {
    playing: Arc<Playing>,
    channels: ChannelCount,
    sample_rate: SampleRate,
    piece: Vec<Sample>,
    position: usize,
}

impl PlayingSource {
    fn new(playing: Arc<Playing>) -> Self {
        let (channels, sample_rate) = {
            let source = playing
                .source
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (source.channels(), source.sample_rate())
        };
        Self {
            playing,
            channels,
            sample_rate,
            piece: Vec::new(),
            position: 0,
        }
    }

    fn refill(&mut self) {
        self.playing.asked.store(true, Ordering::Relaxed);
        let mut source = self
            .playing
            .source
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let samples = PIECE * usize::from(self.channels.get());
        self.piece.clear();
        self.piece
            .extend((0..samples).map(|_| source.next().unwrap_or(0.0)));
        self.position = 0;
    }
}

impl Iterator for PlayingSource {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.position >= self.piece.len() {
            self.refill();
        }
        let sample = self.piece[self.position];
        self.position += 1;
        Some(sample)
    }
}

impl Source for PlayingSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// How often an open output is checked on.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Notices a device that is gone. It then asks for no more sound, so nothing
/// that plays would ever end, and the output stayed open and silent for good.
struct Watch {
    due: Instant,
    /// Checks in a row that found nothing asked for. One is not enough: the
    /// computer may have slept since the last check.
    missed: u32,
}

impl Watch {
    fn new(now: Instant) -> Self {
        Self {
            due: now + CHECK_EVERY,
            missed: 0,
        }
    }

    /// Whether the device is gone. `asked` tells whether it asked for sound
    /// since the last check.
    fn is_gone(&mut self, now: Instant, asked: impl FnOnce() -> bool) -> bool {
        if now >= self.due {
            self.due = now + CHECK_EVERY;
            self.missed = if asked() { 0 } else { self.missed + 1 };
        }
        self.missed > 1
    }
}

/// Close the OS audio output stream after this much silence so idle sessions
/// do not keep an audio mixer callback thread awake continuously.
const IDLE_OUTPUT_TIMEOUT: Duration = Duration::from_secs(10);

/// Wait before retrying a failed audio output device open so transient device
/// handoffs recover without spamming warnings on every notification.
const RETRY_OPEN_COOLDOWN: Duration = Duration::from_secs(5);

struct OutputSlot {
    output: Option<Output>,
    last_failure: Option<Instant>,
}

impl OutputSlot {
    fn new() -> Self {
        Self {
            output: None,
            last_failure: None,
        }
    }

    fn get_or_open(&mut self) -> Option<&Output> {
        if self.output.is_none() {
            let cooling_down = self
                .last_failure
                .is_some_and(|at| at.elapsed() < RETRY_OPEN_COOLDOWN);
            if !cooling_down {
                match Output::open() {
                    Some(output) => {
                        self.output = Some(output);
                        self.last_failure = None;
                    }
                    None => self.last_failure = Some(Instant::now()),
                }
            }
        }
        self.output.as_ref()
    }

    fn close_if_open(&mut self) {
        self.output = None;
    }

    /// How long until an open output is checked on again.
    fn next_check(&self) -> Option<Duration> {
        let watch = &self.output.as_ref()?.watch;
        Some(watch.due.saturating_duration_since(Instant::now()))
    }

    /// Replaces an output whose device is gone. Returns false if there is no
    /// other one: what plays then has to be given up.
    fn keep_playing(&mut self) -> bool {
        let now = Instant::now();
        let gone = self.output.as_mut().is_some_and(|output| {
            let asked = || output.playing.asked.swap(false, Ordering::Relaxed);
            output.watch.is_gone(now, asked)
        });
        if !gone || self.output.as_mut().is_some_and(Output::reopen) {
            return true;
        }
        self.output = None;
        self.last_failure = Some(now);
        false
    }
}

async fn run(commands: Receiver<Command>) {
    let mut output = OutputSlot::new();
    let mut config = AudioConfig::default();
    let mut app_sounds = HashMap::<AppSound, Player>::new();
    let mut preview: Option<(Player, u8)> = None;
    // Dropping it stops the previous one.
    let mut audition: Option<Player> = None;
    let mut custom: Option<CustomSounds> = None;
    // Built-in and custom app sounds are synthesized / loaded lazily on first
    // use instead of eagerly at startup.
    let mut sounds = HashMap::<AppSound, SamplesBuffer>::new();
    // The track of a message; its handle owns the sink, so the older one
    // stops when this is replaced.
    let mut track: Option<TrackHandle> = None;
    // A sound being heard before it is imported.
    let mut listening: Option<TrackHandle> = None;
    // Weak watches on externally owned background video audio handles.
    let mut backgrounds = Vec::<WeakTrack>::new();
    let mut last_command = Instant::now();

    loop {
        if !output.keep_playing() {
            app_sounds.clear();
            preview = None;
            audition = None;
            for handle in track.take().into_iter().chain(listening.take()) {
                handle.fail();
            }
            for background in backgrounds.drain(..) {
                background.fail();
            }
        }
        let wait = output.next_check();
        #[cfg(not(target_family = "wasm"))]
        let received = match wait {
            Some(wait) => commands.recv_timeout(wait),
            None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        #[cfg(target_family = "wasm")]
        let received = browser::receive(&commands, wait).await;
        let command = match received {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => {
                if last_command.elapsed() < IDLE_OUTPUT_TIMEOUT {
                    continue;
                }
                app_sounds.retain(|_, sink| !sink.empty());
                if preview.as_ref().is_some_and(|(sink, _)| sink.empty()) {
                    preview = None;
                }
                if audition.as_ref().is_some_and(Player::empty) {
                    audition = None;
                }
                if track.as_ref().is_some_and(TrackHandle::finished) {
                    track = None;
                }
                if listening.as_ref().is_some_and(TrackHandle::finished) {
                    listening = None;
                }
                backgrounds.retain(WeakTrack::is_active);
                if app_sounds.is_empty()
                    && preview.is_none()
                    && audition.is_none()
                    && track.is_none()
                    && listening.is_none()
                    && backgrounds.is_empty()
                {
                    output.close_if_open();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        last_command = Instant::now();

        // Reap finished players on every command as well, not only after 10 s
        // of total silence, so active chat notifications cannot pin finished
        // PCM feeds or soundboard previews indefinitely.
        app_sounds.retain(|_, sink| !sink.empty());
        if preview.as_ref().is_some_and(|(sink, _)| sink.empty()) {
            preview = None;
        }
        if audition.as_ref().is_some_and(Player::empty) {
            audition = None;
        }
        if track.as_ref().is_some_and(TrackHandle::finished) {
            track = None;
        }
        if listening.as_ref().is_some_and(TrackHandle::finished) {
            listening = None;
        }
        backgrounds.retain(WeakTrack::is_active);
        match command {
            Command::Configure(new_config) => {
                config = new_config;
                let volume = gain(config.volume);
                app_sounds.retain(|sound, sink| {
                    sink.set_volume(volume);
                    config.is_enabled(*sound)
                });
                if let Some((sink, clip_volume)) = &preview {
                    sink.set_volume(volume * gain(*clip_volume));
                }
            }
            Command::Play(sound) if config.is_enabled(sound) && config.volume > 0 => {
                if sound.repeats() && app_sounds.contains_key(&sound) {
                    continue;
                }
                if let Some(output) = output.get_or_open() {
                    let buffer = sounds
                        .entry(sound)
                        .or_insert_with(|| sound_buffer(custom.as_ref(), sound));
                    let sink = output.sink(gain(config.volume));
                    if sound.repeats() {
                        sink.append(buffer.clone().repeat_infinite());
                    } else {
                        sink.append(buffer.clone());
                    }
                    app_sounds.insert(sound, sink);
                }
            }
            Command::Play(_) => {}
            Command::Stop(sound) => {
                app_sounds.remove(&sound);
            }
            Command::Audition(sound) => {
                if config.volume > 0
                    && let Some(output) = output.get_or_open()
                {
                    let buffer = sounds
                        .entry(sound)
                        .or_insert_with(|| sound_buffer(custom.as_ref(), sound));
                    let sink = output.sink(gain(config.volume));
                    sink.append(buffer.clone());
                    audition = Some(sink);
                }
            }
            Command::PlayClip(soundboard, id) if config.volume > 0 => {
                let Some(output) = output.get_or_open() else {
                    continue;
                };
                match soundboard.load_clip(id) {
                    Ok((clip, pcm)) => {
                        let sink = output.sink(gain(config.volume) * gain(clip.volume));
                        let (channels, rate) = rodio_format(pcm.channels, pcm.sample_rate);
                        sink.append(SamplesBuffer::new(channels, rate, pcm.samples));
                        preview = Some((sink, clip.volume));
                    }
                    Err(error) => tracing::warn!(%error, %id, "could not play soundboard clip"),
                }
            }
            Command::PlayClip(_, _) => {}
            Command::CustomSounds(new_custom) => {
                custom = Some(new_custom);
                sounds.clear();
            }
            Command::Reload(sound) => {
                sounds.remove(&sound);
            }
            Command::PlayTrack(handle, pcm, start) => {
                if let Some(old) = track.take() {
                    old.stop();
                }
                let Some(output) = output.get_or_open() else {
                    handle.fail();
                    continue;
                };
                handle.attach(output.sink(1.0), TrackSource::new(pcm, start));
                track = Some(handle);
            }
            Command::PlayFeed(handle, feed, start) => {
                if let Some(old) = track.take() {
                    old.stop();
                }
                let (Some(output), Some(source)) = (output.get_or_open(), feed.source(start))
                else {
                    handle.fail();
                    continue;
                };
                handle.attach(output.sink(1.0), source);
                track = Some(handle);
            }
            Command::PlayBackground(handle, feed, start) => {
                let (Some(output), Some(source)) = (output.get_or_open(), feed.source(start))
                else {
                    handle.fail();
                    continue;
                };
                handle.attach(output.sink(1.0), source);
                backgrounds.retain(WeakTrack::is_active);
                backgrounds.push(handle.weak());
            }
            Command::PlayPreview(handle, pcm) => {
                if let Some(old) = listening.take() {
                    old.stop();
                }
                let Some(output) = output.get_or_open() else {
                    handle.fail();
                    continue;
                };
                handle.attach(
                    output.sink(gain(config.volume)),
                    TrackSource::new(pcm, Duration::ZERO),
                );
                listening = Some(handle);
            }
        }
    }
}

/// The own file of `sound` when there is a readable one, else the built-in sound.
fn sound_buffer(custom: Option<&CustomSounds>, sound: AppSound) -> SamplesBuffer {
    match custom.and_then(|custom| custom.load(sound)) {
        Some(pcm) => {
            let (channels, rate) = rodio_format(pcm.channels, pcm.sample_rate);
            SamplesBuffer::new(channels, rate, pcm.samples)
        }
        None => synthesis::buffer(sound),
    }
}

fn gain(volume: u8) -> f32 {
    f32::from(volume.min(100)) / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One device after the other, as far as the sound is concerned.
    fn take(device: &mut PlayingSource, samples: usize) -> Vec<Sample> {
        device.take(samples).collect()
    }

    /// The headset is unplugged during a voice message.
    #[test]
    fn sound_goes_on_where_it_was_on_the_next_device() {
        let (channels, rate) = rodio_format(1, 48_000);
        let (sounds, playing) = Playing::new(channels, rate);
        let mut headset = PlayingSource::new(playing.clone());
        assert_eq!(take(&mut headset, PIECE), [0.0; PIECE], "nothing plays yet");

        let rising: Vec<Sample> = (0..PIECE * 4).map(|i| i as Sample / 1000.0).collect();
        let sink = Player::connect_new(&sounds);
        sink.append(SamplesBuffer::new(channels, rate, rising.clone()));
        let mut heard = take(&mut headset, PIECE * 2);
        drop(headset);
        assert!(!sink.empty());
        let mut speakers = PlayingSource::new(playing);
        heard.extend(take(&mut speakers, PIECE * 2));
        assert_eq!(heard, rising);
        // The end is noticed too, so the output can be closed again.
        take(&mut speakers, PIECE * 2);
        assert!(sink.empty());
    }

    #[test]
    fn a_device_that_asks_for_nothing_twice_is_gone() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut watch = Watch::new(start);
        assert!(!watch.is_gone(at(2), || true));
        assert!(!watch.is_gone(at(4), || false));
        // A command in between is not a check.
        assert!(!watch.is_gone(at(5), || unreachable!()));
        assert!(watch.is_gone(at(6), || false));

        // The computer slept: the device goes on right after.
        let mut watch = Watch::new(start);
        assert!(!watch.is_gone(at(3600), || false));
        assert!(!watch.is_gone(at(3602), || true));
        assert!(!watch.is_gone(at(3604), || false));
    }
}
