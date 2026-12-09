//! Feeds the published microphone track with captured frames and mixes
//! soundboard clips into it. One task owns the track, so muting and clips
//! cannot race.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use matrix_rtc_transport::{AudioFrame, LocalTrackHandle};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{self, MissedTickBehavior};
use tracing::debug;

use crate::audio::PlaybackMix;
use crate::pcm::{FRAME_SAMPLES, SAMPLE_RATE};
use crate::soundboard::{PlayError, SoundboardMix, TrackQueue};

const FRAME_TIME: Duration = Duration::from_millis(10);

pub(crate) enum MicCommand {
    Mute(bool),
    Deafen(bool),
    Playback(Option<PlaybackMix>),
    Play {
        samples: Vec<f32>,
        local_gain: f32,
        reply: oneshot::Sender<Result<()>>,
    },
}

pub(crate) fn spawn(
    track: Arc<dyn LocalTrackHandle>,
    frames: async_channel::Receiver<AudioFrame>,
    playback: Option<PlaybackMix>,
) -> (async_channel::Sender<MicCommand>, JoinHandle<()>) {
    let (commands, receiver) = async_channel::unbounded();
    let task = tokio::spawn(
        Microphone {
            track,
            playback,
            soundboard: SoundboardMix::default(),
            muted: false,
            deafened: false,
            track_muted: false,
            queue: TrackQueue::default(),
            restore_mute_at: None,
        }
        .run(frames, receiver),
    );
    (commands, task)
}

struct Microphone {
    track: Arc<dyn LocalTrackHandle>,
    playback: Option<PlaybackMix>,
    soundboard: SoundboardMix,
    muted: bool,
    deafened: bool,
    track_muted: bool,
    queue: TrackQueue,
    restore_mute_at: Option<Instant>,
}

impl Microphone {
    async fn run(
        mut self,
        frames: async_channel::Receiver<AudioFrame>,
        commands: async_channel::Receiver<MicCommand>,
    ) {
        let mut clock = time::interval(FRAME_TIME);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let playing = self.soundboard.is_playing();
            tokio::select! {
                biased;
                command = commands.recv() => {
                    let Ok(command) = command else { break };
                    self.command(command);
                    if !playing && self.soundboard.is_playing() {
                        clock.reset_immediately();
                    }
                }
                _ = clock.tick(), if playing || self.restore_mute_at.is_some() => {
                    self.tick(frames.try_recv().ok()).await;
                }
                frame = frames.recv(), if !playing && self.restore_mute_at.is_none() => {
                    let Ok(frame) = frame else { break };
                    self.forward_mic(frame).await;
                }
            }
        }
    }

    fn command(&mut self, command: MicCommand) {
        match command {
            MicCommand::Mute(muted) if muted != self.muted => {
                self.muted = muted;
                self.restore_mute_at = None;
                self.mute_track(muted);
            }
            MicCommand::Mute(_) => {}
            MicCommand::Deafen(deafened) => {
                self.deafened = deafened;
                if deafened {
                    self.soundboard.cancel(Instant::now());
                    self.restore_mute_at = None;
                    self.mute_track(self.muted);
                }
            }
            MicCommand::Playback(playback) => self.playback = playback,
            MicCommand::Play {
                samples,
                local_gain,
                reply,
            } => {
                let result = if self.deafened {
                    Err(anyhow!("Undeafen to use the soundboard."))
                } else {
                    self.soundboard
                        .start(samples, local_gain, Instant::now())
                        .map_err(|error| match error {
                            PlayError::Empty => anyhow!("The clip has no audio."),
                            PlayError::Playing => anyhow!("A soundboard clip is already playing."),
                            PlayError::Cooldown => anyhow!("Wait a second between clips."),
                        })
                };
                let _ = reply.send(result);
            }
        }
    }

    async fn tick(&mut self, frame: Option<AudioFrame>) {
        let now = Instant::now();
        if self.restore_mute_at.is_some_and(|deadline| now >= deadline) {
            self.restore_mute_at = None;
            self.mute_track(self.muted);
        }
        if !self.soundboard.is_playing() {
            if let Some(frame) = frame {
                self.forward_mic(frame).await;
            }
            return;
        }
        // Unmuting would send whatever was said just before muting.
        if self.muted && self.queue.holds_mic_audio(now) {
            return;
        }
        self.restore_mute_at = None;
        self.mute_track(false);

        // The clip has its own clock and can play even without a microphone.
        // Muting always substitutes silence for physical input before mixing.
        let mic = if self.muted { None } else { frame };
        let has_mic = mic.is_some();
        let mut frame = mic.unwrap_or_else(|| AudioFrame {
            data: vec![0; FRAME_SAMPLES],
            sample_rate: SAMPLE_RATE,
            num_channels: 1,
            samples_per_channel: FRAME_SAMPLES as u32,
        });
        let mut local = [0.0; FRAME_SAMPLES];
        self.soundboard.mix(&mut frame.data, &mut local, now);
        if let Some(playback) = &self.playback {
            playback.push_soundboard(&local);
        }
        self.forward(frame, has_mic).await;
        // Muting right away would cut off the end of the clip.
        if self.muted && !self.soundboard.is_playing() {
            self.restore_mute_at = Some(self.queue.drained_at(Instant::now()));
        }
    }

    async fn forward_mic(&mut self, frame: AudioFrame) {
        if !self.muted {
            self.forward(frame, true).await;
        }
    }

    async fn forward(&mut self, frame: AudioFrame, has_mic: bool) {
        match self.track.capture_audio(frame).await {
            Ok(()) => self.queue.push(FRAME_TIME, has_mic, Instant::now()),
            Err(error) => debug!("microphone frame rejected: {error}"),
        }
    }

    fn mute_track(&mut self, muted: bool) {
        if self.track_muted != muted {
            match self.track.set_muted(muted) {
                Ok(()) => self.track_muted = muted,
                Err(error) => debug!("muting the published microphone failed: {error}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use async_trait::async_trait;
    use matrix_rtc_transport::{MediaStreamKind, TransportError};

    use super::*;
    use crate::pcm::{f32_to_i16, i16_to_f32};

    const MIC: i16 = 1_000;
    const CLIP: f32 = 0.5;

    /// A published track that remembers what it was given.
    #[derive(Default)]
    struct Track {
        muted: AtomicBool,
        /// The first sample of each frame; the tests send constant signals.
        sent: Mutex<Vec<i16>>,
    }

    #[async_trait]
    impl LocalTrackHandle for Track {
        fn kind(&self) -> MediaStreamKind {
            MediaStreamKind::Microphone
        }

        fn set_muted(&self, muted: bool) -> Result<(), TransportError> {
            self.muted.store(muted, Ordering::SeqCst);
            Ok(())
        }

        async fn capture_audio(&self, frame: AudioFrame) -> Result<(), TransportError> {
            self.sent.lock().unwrap().push(frame.data[0]);
            Ok(())
        }
    }

    /// A microphone that delivers a frame every 10 ms.
    fn live_microphone() -> (async_channel::Receiver<AudioFrame>, JoinHandle<()>) {
        let (sender, receiver) = async_channel::bounded(50);
        let task = tokio::spawn(async move {
            loop {
                let _ = sender.try_send(AudioFrame {
                    data: vec![MIC; FRAME_SAMPLES],
                    sample_rate: SAMPLE_RATE,
                    num_channels: 1,
                    samples_per_channel: FRAME_SAMPLES as u32,
                });
                time::sleep(FRAME_TIME).await;
            }
        });
        (receiver, task)
    }

    async fn play(commands: &async_channel::Sender<MicCommand>, frames: usize) {
        let (reply, result) = oneshot::channel();
        commands
            .try_send(MicCommand::Play {
                samples: vec![CLIP; FRAME_SAMPLES * frames],
                local_gain: 1.0,
                reply,
            })
            .unwrap();
        result.await.unwrap().unwrap();
    }

    async fn eventually(mut done: impl FnMut() -> bool) {
        time::timeout(Duration::from_secs(5), async {
            while !done() {
                time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("the microphone task did not get there");
    }

    fn audible(mix: &PlaybackMix) -> bool {
        mix.take_frame().iter().any(|sample| *sample != 0.0)
    }

    #[tokio::test]
    async fn a_muted_microphone_sends_only_the_clip() {
        let track = Arc::new(Track::default());
        let (frames, input) = live_microphone();
        let (commands, task) = spawn(track.clone(), frames, None);
        commands.try_send(MicCommand::Mute(true)).unwrap();

        play(&commands, 5).await;
        eventually(|| track.sent.lock().unwrap().len() == 5 && track.muted.load(Ordering::SeqCst))
            .await;

        assert_eq!(*track.sent.lock().unwrap(), [f32_to_i16(CLIP); 5]);
        task.abort();
        input.abort();
    }

    #[tokio::test]
    async fn a_clip_joins_the_microphone_and_follows_the_output_device() {
        let track = Arc::new(Track::default());
        let (frames, input) = live_microphone();
        let (old, new) = (PlaybackMix::detached(), PlaybackMix::detached());
        let (commands, task) = spawn(track.clone(), frames, Some(old.clone()));

        play(&commands, 300).await;
        eventually(|| audible(&old)).await;
        let mixed = f32_to_i16(i16_to_f32(MIC) + CLIP);
        eventually(|| track.sent.lock().unwrap().contains(&mixed)).await;

        commands
            .try_send(MicCommand::Playback(Some(new.clone())))
            .unwrap();
        eventually(|| audible(&new)).await;
        while audible(&old) {}
        // Several clip frames later, nothing new reaches the old device.
        let sent = track.sent.lock().unwrap().len();
        eventually(|| track.sent.lock().unwrap().len() >= sent + 5).await;
        assert!(!audible(&old));
        assert!(!track.muted.load(Ordering::SeqCst));
        task.abort();
        input.abort();
    }
}
