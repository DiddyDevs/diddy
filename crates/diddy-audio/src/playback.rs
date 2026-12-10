use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use rodio::buffer::SamplesBuffer;
use rodio::{OutputStream, OutputStreamBuilder, Sink, Source};

use crate::synthesis::{self, SOUNDS};
use crate::{AppSound, AudioConfig, ClipId, Soundboard};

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
}

struct Output {
    stream: OutputStream,
    sounds: HashMap<AppSound, SamplesBuffer>,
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
        Some(Self {
            stream,
            sounds: SOUNDS
                .into_iter()
                .map(|sound| (sound, synthesis::buffer(sound)))
                .collect(),
        })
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
                    && let Some(buffer) = output.sounds.get(&sound)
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
                    && let Some(buffer) = output.sounds.get(&sound)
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
        }
    }
}

fn gain(volume: u8) -> f32 {
    f32::from(volume.min(100)) / 100.0
}
