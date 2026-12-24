use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use rodio::buffer::SamplesBuffer;
use rodio::{OutputStream, OutputStreamBuilder, Sink, Source};

use crate::synthesis;
use crate::track::{TrackSource, WeakTrack};
use crate::{
    AppSound, AudioConfig, ClipId, CustomSounds, PcmFeed, Soundboard, TrackHandle, TrackPcm,
};

/// A cloneable handle. Sending commands does not wait on the device or filesystem.
#[derive(Clone)]
pub struct AudioPlayer(Sender<Command>);

impl Default for AudioPlayer {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        if let Err(error) = thread::Builder::new()
            .name("diddy-audio".into())
            .spawn(move || run(receiver))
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
    stream: OutputStream,
}

impl Output {
    fn open() -> Option<Self> {
        let mut stream = match OutputStreamBuilder::from_default_device()
            .and_then(|builder| builder.open_stream_or_fallback())
        {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "audio output unavailable");
                return None;
            }
        };
        stream.log_on_drop(false);
        Some(Self { stream })
    }

    fn sink(&self, volume: f32) -> Sink {
        let sink = Sink::connect_new(self.stream.mixer());
        sink.set_volume(volume);
        sink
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
    last_failure: Option<web_time::Instant>,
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
                    None => self.last_failure = Some(web_time::Instant::now()),
                }
            }
        }
        self.output.as_ref()
    }

    fn close_if_open(&mut self) {
        self.output = None;
    }
}

fn run(commands: Receiver<Command>) {
    let mut output = OutputSlot::new();
    let mut config = AudioConfig::default();
    let mut app_sounds = HashMap::<AppSound, Sink>::new();
    let mut preview: Option<(Sink, u8)> = None;
    // Dropping it stops the previous one.
    let mut audition: Option<Sink> = None;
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

    loop {
        let command = if output.output.is_some() {
            match commands.recv_timeout(IDLE_OUTPUT_TIMEOUT) {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) => {
                    app_sounds.retain(|_, sink| !sink.empty());
                    if preview.as_ref().is_some_and(|(sink, _)| sink.empty()) {
                        preview = None;
                    }
                    if audition.as_ref().is_some_and(Sink::empty) {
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
            }
        } else {
            match commands.recv() {
                Ok(command) => command,
                Err(_) => break,
            }
        };

        // Reap finished players on every command as well, not only after 10 s
        // of total silence, so active chat notifications cannot pin finished
        // PCM feeds or soundboard previews indefinitely.
        app_sounds.retain(|_, sink| !sink.empty());
        if preview.as_ref().is_some_and(|(sink, _)| sink.empty()) {
            preview = None;
        }
        if audition.as_ref().is_some_and(Sink::empty) {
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
                        sink.append(SamplesBuffer::new(
                            pcm.channels,
                            pcm.sample_rate,
                            pcm.samples,
                        ));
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
        Some(pcm) => SamplesBuffer::new(pcm.channels, pcm.sample_rate, pcm.samples),
        None => synthesis::buffer(sound),
    }
}

fn gain(volume: u8) -> f32 {
    f32::from(volume.min(100)) / 100.0
}
