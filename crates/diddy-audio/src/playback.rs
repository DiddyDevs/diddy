use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use rodio::buffer::SamplesBuffer;
use rodio::{OutputStream, OutputStreamBuilder, Sink, Source};

use crate::synthesis::{self, SOUNDS};
use crate::track::TrackSource;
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
        let handle = TrackHandle::default();
        let _ = self
            .0
            .send(Command::PlayTrack(handle.clone(), pcm, start, speed));
        handle
    }

    /// Plays sound that is still being decoded as the one message track,
    /// like [`Self::play_track`]. The feed must know its format.
    pub fn play_feed(&self, feed: PcmFeed, start: Duration, speed: f32) -> TrackHandle {
        let handle = TrackHandle::default();
        let _ = self
            .0
            .send(Command::PlayFeed(handle.clone(), feed, start, speed));
        handle
    }

    /// Plays a video background independently of message playback and
    /// previews. The view owns the handle, so closing it stops the sound.
    pub fn play_background(&self, pcm: TrackPcm, start: Duration, volume: f32) -> TrackHandle {
        let handle = TrackHandle::default();
        let _ = self
            .0
            .send(Command::PlayBackground(handle.clone(), pcm, start, volume));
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
    PlayTrack(TrackHandle, TrackPcm, Duration, f32),
    PlayFeed(TrackHandle, PcmFeed, Duration, f32),
    PlayPreview(TrackHandle, TrackPcm),
    PlayBackground(TrackHandle, TrackPcm, Duration, f32),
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

fn run(commands: Receiver<Command>) {
    // Keep the stream on this thread. Remember failed opens so later commands stay quiet.
    let output = OnceCell::new();
    let mut config = AudioConfig::default();
    let mut app_sounds = HashMap::<AppSound, Sink>::new();
    let mut preview: Option<(Sink, u8)> = None;
    // Dropping it stops the previous one.
    let mut _audition: Option<Sink> = None;
    let mut custom: Option<CustomSounds> = None;
    let mut sounds: HashMap<AppSound, SamplesBuffer> = SOUNDS
        .into_iter()
        .map(|sound| (sound, synthesis::buffer(sound)))
        .collect();
    // The track of a message; its handle owns the sink, so the older one
    // stops when this is replaced.
    let mut _track: Option<TrackHandle> = None;
    // A sound being heard before it is imported.
    let mut listening: Option<TrackHandle> = None;

    for command in commands {
        app_sounds.retain(|_, sink| !sink.empty());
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
                if let Some(output) = output.get_or_init(Output::open)
                    && let Some(buffer) = sounds.get(&sound)
                {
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
                    && let Some(output) = output.get_or_init(Output::open)
                    && let Some(buffer) = sounds.get(&sound)
                {
                    let sink = output.sink(gain(config.volume));
                    sink.append(buffer.clone());
                    _audition = Some(sink);
                }
            }
            Command::PlayClip(soundboard, id) if config.volume > 0 => {
                let Some(output) = output.get_or_init(Output::open) else {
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
                for sound in SOUNDS {
                    sounds.insert(sound, sound_buffer(Some(&new_custom), sound));
                }
                custom = Some(new_custom);
            }
            Command::Reload(sound) => {
                sounds.insert(sound, sound_buffer(custom.as_ref(), sound));
            }
            Command::PlayTrack(handle, pcm, start, speed) => {
                if let Some(old) = _track.take() {
                    old.stop();
                }
                let Some(output) = output.get_or_init(Output::open) else {
                    handle.fail();
                    continue;
                };
                let sink = output.sink(1.0);
                sink.set_speed(speed.clamp(0.25, 4.0));
                sink.append(TrackSource::new(pcm, start));
                handle.attach(sink);
                _track = Some(handle);
            }
            Command::PlayFeed(handle, feed, start, speed) => {
                if let Some(old) = _track.take() {
                    old.stop();
                }
                let (Some(output), Some(source)) =
                    (output.get_or_init(Output::open), feed.source(start))
                else {
                    handle.fail();
                    continue;
                };
                let sink = output.sink(1.0);
                sink.set_speed(speed.clamp(0.25, 4.0));
                sink.append(source);
                handle.attach(sink);
                _track = Some(handle);
            }
            Command::PlayBackground(handle, pcm, start, volume) => {
                let Some(output) = output.get_or_init(Output::open) else {
                    handle.fail();
                    continue;
                };
                let sink = output.sink(volume.clamp(0., 1.));
                sink.append(TrackSource::new(pcm, start));
                handle.attach(sink);
            }
            Command::PlayPreview(handle, pcm) => {
                if let Some(old) = listening.take() {
                    old.stop();
                }
                let Some(output) = output.get_or_init(Output::open) else {
                    handle.fail();
                    continue;
                };
                let sink = output.sink(gain(config.volume));
                sink.append(TrackSource::new(pcm, Duration::ZERO));
                handle.attach(sink);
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
