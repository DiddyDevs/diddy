//! Feeds the published microphone track with captured frames and mixes
//! soundboard clips into it. One task owns the track, so muting and clips
//! cannot race.
//!
//! While the microphone delivers, its frames set the pace of a clip. A timer
//! takes over when there is nothing to mix into: muted, or no microphone.
//!
//! What is wrong with a microphone that does not work is worked out in
//! [`diagnosis`], with the system's permission from [`access`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use diddy_rtc::media::AudioFrame;
use nnnoiseless::DenoiseState;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time;
use tracing::debug;

use crate::audio::{PlaybackMix, Processing};
use crate::failure::CallFailure;
use crate::pcm::{FRAME_SAMPLES, SAMPLE_RATE};
use crate::rtc::livekit::LocalTrack;
use crate::soundboard::{ClipPlaying, PlayError, SoundboardMix, TrackQueue};
use crate::view::CallAudio;
use muted_talk::MutedTalk;

pub(crate) mod access;
pub(crate) mod diagnosis;
pub(crate) mod muted_talk;

const FRAME_TIME: Duration = Duration::from_millis(10);
/// Without a frame for this long, the microphone no longer sets the pace.
const MIC_STALLED: Duration = Duration::from_millis(100);

pub(crate) enum MicCommand {
    /// Muted or not, and the number of the switches, for the reminder.
    Mute(bool, u64),
    /// The reminder for talking while muted is up.
    Reminded,
    Deafen(bool),
    /// The speakers the clip is also played on, which change with the device.
    Playback(Option<PlaybackMix>),
    Play {
        samples: Vec<f32>,
        local_gain: f32,
        reply: oneshot::Sender<Result<ClipPlaying>>,
    },
    /// Ends the clip, if one is playing.
    StopClip,
}

/// Starts the task. `audio` is what the call starts with; a muted track has
/// already been muted by the caller.
pub(crate) fn spawn(
    track: Arc<dyn LocalTrack>,
    frames: async_channel::Receiver<AudioFrame>,
    playback: Option<PlaybackMix>,
    audio: CallAudio,
    processing: Processing,
    heard: async_channel::Sender<u64>,
) -> (async_channel::Sender<MicCommand>, JoinHandle<()>) {
    let (commands, receiver) = async_channel::unbounded();
    let task = tokio::spawn(
        Microphone {
            track,
            processing,
            heard,
            talk: MutedTalk::default(),
            judge: None,
            playback,
            soundboard: SoundboardMix::default(),
            muted: audio.muted,
            deafened: audio.deafened,
            track_muted: audio.muted,
            queue: TrackQueue::default(),
            restore_mute_at: None,
            mic_at: None,
        }
        .run(frames, receiver),
    );
    (commands, task)
}

struct Microphone {
    processing: Processing,
    /// Where to tell that somebody talks into the muted microphone.
    heard: async_channel::Sender<u64>,
    talk: MutedTalk,
    judge: Option<Box<DenoiseState<'static>>>,
    track: Arc<dyn LocalTrack>,
    playback: Option<PlaybackMix>,
    soundboard: SoundboardMix,
    muted: bool,
    deafened: bool,
    /// What the track was last told; a clip unmutes it for a while.
    track_muted: bool,
    queue: TrackQueue,
    /// When to mute the track again after a clip played while muted.
    restore_mute_at: Option<Instant>,
    /// When the microphone last delivered.
    mic_at: Option<Instant>,
}

impl Microphone {
    async fn run(
        mut self,
        frames: async_channel::Receiver<AudioFrame>,
        commands: async_channel::Receiver<MicCommand>,
    ) {
        // A late tick is caught up on, so a clip keeps its speed even where
        // timers are coarse (about 15 ms on Windows).
        let mut clock = time::interval(FRAME_TIME);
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
                frame = frames.recv() => {
                    let Ok(frame) = frame else { break };
                    self.microphone_frame(frame).await;
                }
                _ = clock.tick(), if playing || self.restore_mute_at.is_some() => {
                    self.tick().await;
                }
            }
        }
    }

    fn command(&mut self, command: MicCommand) {
        match command {
            MicCommand::Mute(muted, switches) => {
                let changed = muted != self.muted;
                self.talk.switched(switches, changed);
                if changed {
                    self.muted = muted;
                    self.judge = None;
                    self.restore_mute_at = None;
                    self.mute_track(muted);
                }
            }
            MicCommand::Reminded => self.talk.reminded(),
            MicCommand::Deafen(deafened) => {
                self.deafened = deafened;
                if deafened {
                    self.stop_clip();
                }
            }
            MicCommand::StopClip => self.stop_clip(),
            MicCommand::Playback(playback) => self.playback = playback,
            MicCommand::Play {
                samples,
                local_gain,
                reply,
            } => {
                let result = if self.deafened {
                    Err(anyhow::Error::new(CallFailure::SoundboardDeafened))
                } else {
                    self.soundboard
                        .start(samples, local_gain, Instant::now())
                        .map_err(|error| match error {
                            PlayError::Empty => anyhow::Error::new(CallFailure::ClipEmpty),
                            PlayError::Playing => anyhow::Error::new(CallFailure::ClipPlaying),
                            PlayError::Cooldown => anyhow::Error::new(CallFailure::ClipCooldown),
                        })
                };
                let _ = reply.send(result);
            }
        }
    }

    fn stop_clip(&mut self) {
        self.soundboard.cancel(Instant::now());
        self.restore_mute_at = None;
        self.mute_track(self.muted);
    }

    /// Nothing of a muted microphone is ever sent.
    async fn microphone_frame(&mut self, mut frame: AudioFrame) {
        self.mic_at = Some(Instant::now());
        if self.muted {
            self.listen_while_muted(&frame.data);
            return;
        }
        if self.soundboard.is_playing() {
            self.mix(&mut frame.data);
        }
        self.forward(frame, true).await;
    }

    /// Judges whether somebody talks. Nothing of the frame is kept or sent.
    fn listen_while_muted(&mut self, data: &[i16]) {
        if data.len() != FRAME_SAMPLES {
            return;
        }
        let listens = !self.deafened && self.processing.cancels_echo();
        if !listens {
            // What it heard so far is of no use later.
            self.judge = None;
        }
        let power: f32 = data.iter().map(|&s| f32::from(s).powi(2)).sum();
        let rms = (power / FRAME_SAMPLES as f32).sqrt();
        let heard = self.talk.frame(listens, rms, || {
            let mut input = [0.0; FRAME_SAMPLES];
            crate::pcm::i16_to_pcm_f32(data, &mut input);
            self.judge
                .get_or_insert_with(DenoiseState::new)
                .process_frame(&mut [0.0; FRAME_SAMPLES], &input)
        });
        if let Some(switches) = heard {
            let _ = self.heard.try_send(switches);
        }
    }

    /// Sends the clip on its own where there is no microphone to mix it into.
    async fn tick(&mut self) {
        let now = Instant::now();
        if self.restore_mute_at.is_some_and(|deadline| now >= deadline) {
            self.restore_mute_at = None;
            self.mute_track(self.muted);
        }
        if !self.soundboard.is_playing() {
            return;
        }
        if !self.muted && self.mic_at.is_some_and(|at| now < at + MIC_STALLED) {
            return;
        }
        // Unmuting would send whatever was said just before muting.
        if self.muted && self.queue.holds_mic_audio(now) {
            return;
        }
        self.restore_mute_at = None;
        self.mute_track(false);

        let mut data = vec![0; FRAME_SAMPLES];
        self.mix(&mut data);
        self.forward(
            AudioFrame {
                data,
                sample_rate: SAMPLE_RATE,
                num_channels: 1,
                samples_per_channel: FRAME_SAMPLES as u32,
            },
            false,
        )
        .await;
        // Muting right away would cut off the end of the clip.
        if self.muted && !self.soundboard.is_playing() {
            self.restore_mute_at = Some(self.queue.drained_at(Instant::now()));
        }
    }

    /// Adds the next piece of the clip to `data` and to our own speakers.
    fn mix(&mut self, data: &mut [i16]) {
        let mut local = [0.0; FRAME_SAMPLES];
        self.soundboard.mix(data, &mut local, Instant::now());
        if let Some(playback) = &self.playback {
            playback.push_soundboard(&local);
        }
    }

    async fn forward(&mut self, frame: AudioFrame, has_mic: bool) {
        // Meter point (a): what is handed to LiveKit for publishing.
        #[cfg(feature = "test-control")]
        crate::meter::capture().record_i16(&frame.data);
        match self.track.capture_audio(frame).await {
            Ok(()) => self.queue.push(FRAME_TIME, has_mic, Instant::now()),
            Err(error) => debug!("microphone frame rejected: {error}"),
        }
    }

    fn mute_track(&mut self, muted: bool) {
        if self.track_muted != muted {
            self.track.set_muted(muted);
            self.track_muted = muted;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use diddy_rtc::media::{SendLayer, VideoFrame};
    use futures_util::future::{BoxFuture, ready};

    use super::*;
    use crate::pcm::{f32_to_i16, i16_to_f32};
    use crate::rtc::livekit::TrackError;

    const MIC: i16 = 1_000;
    const CLIP: f32 = 0.5;

    /// A published track that remembers what it was given.
    #[derive(Default)]
    struct Track {
        muted: AtomicBool,
        /// The first sample of each frame; the tests send constant signals.
        sent: Mutex<Vec<i16>>,
    }

    impl LocalTrack for Track {
        fn capture_audio(&self, frame: AudioFrame) -> BoxFuture<'_, Result<(), TrackError>> {
            self.sent.lock().unwrap().push(frame.data[0]);
            Box::pin(ready(Ok(())))
        }

        fn capture_video(&self, _: VideoFrame) -> Result<(), TrackError> {
            Err(TrackError::Gone)
        }

        fn set_muted(&self, muted: bool) {
            self.muted.store(muted, Ordering::SeqCst);
        }

        fn send_layers(&self) -> BoxFuture<'_, Option<Vec<SendLayer>>> {
            Box::pin(ready(None))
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

    async fn play(commands: &async_channel::Sender<MicCommand>, frames: usize) -> ClipPlaying {
        let (reply, result) = oneshot::channel();
        commands
            .try_send(MicCommand::Play {
                samples: vec![CLIP; FRAME_SAMPLES * frames],
                local_gain: 1.0,
                reply,
            })
            .unwrap();
        result.await.unwrap().unwrap()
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
    async fn loud_muted_frames_never_reach_the_track() {
        let track = Arc::new(Track::default());
        let (sender, frames) = async_channel::bounded(8);
        let processing = Processing::default();
        assert!(processing.cancels_echo());
        let (_commands, task) = spawn(
            track.clone(),
            frames,
            None,
            CallAudio {
                muted: true,
                deafened: false,
            },
            processing,
            async_channel::unbounded().0,
        );
        for _ in 0..300 {
            sender
                .send(AudioFrame {
                    data: vec![MIC; FRAME_SAMPLES],
                    sample_rate: SAMPLE_RATE,
                    num_channels: 1,
                    samples_per_channel: FRAME_SAMPLES as u32,
                })
                .await
                .unwrap();
        }
        drop(sender);
        task.await.unwrap();
        assert!(track.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_muted_microphone_sends_only_the_clip() {
        let track = Arc::new(Track::default());
        let (frames, input) = live_microphone();
        let (commands, task) = spawn(
            track.clone(),
            frames,
            None,
            CallAudio::default(),
            Processing::default(),
            async_channel::unbounded().0,
        );
        commands.try_send(MicCommand::Mute(true, 1)).unwrap();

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
        let (commands, task) = spawn(
            track.clone(),
            frames,
            Some(old.clone()),
            CallAudio::default(),
            Processing::default(),
            async_channel::unbounded().0,
        );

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

    /// A clip started right after muting a live microphone waits only for what
    /// is queued, not for the transport's whole second.
    #[tokio::test]
    async fn a_clip_right_after_muting_starts_at_once() {
        let track = Arc::new(Track::default());
        let (frames, input) = live_microphone();
        let (commands, task) = spawn(
            track.clone(),
            frames,
            None,
            CallAudio::default(),
            Processing::default(),
            async_channel::unbounded().0,
        );
        time::sleep(Duration::from_millis(200)).await;
        commands.try_send(MicCommand::Mute(true, 1)).unwrap();

        let started = Instant::now();
        play(&commands, 3).await;
        eventually(|| track.sent.lock().unwrap().contains(&f32_to_i16(CLIP))).await;
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "{:?}",
            started.elapsed()
        );
        task.abort();
        input.abort();
    }

    #[tokio::test]
    async fn without_a_microphone_a_clip_is_sent_whole() {
        let track = Arc::new(Track::default());
        let (frames_tx, frames) = async_channel::bounded(1);
        let (commands, task) = spawn(
            track.clone(),
            frames,
            None,
            CallAudio::default(),
            Processing::default(),
            async_channel::unbounded().0,
        );

        play(&commands, 4).await;
        eventually(|| track.sent.lock().unwrap().len() == 4).await;
        assert_eq!(*track.sent.lock().unwrap(), [f32_to_i16(CLIP); 4]);
        assert!(!track.muted.load(Ordering::SeqCst));
        drop(frames_tx);
        task.abort();
    }

    /// Stopped while muted, nothing more is heard, the microphone included, and
    /// another clip can follow.
    #[tokio::test]
    async fn a_stopped_clip_is_over_at_once() {
        let track = Arc::new(Track::default());
        let (frames, input) = live_microphone();
        let audio = CallAudio {
            muted: true,
            deafened: false,
        };
        let (commands, task) = spawn(
            track.clone(),
            frames,
            None,
            audio,
            Processing::default(),
            async_channel::unbounded().0,
        );

        let playing = play(&commands, 500).await;
        eventually(|| !track.sent.lock().unwrap().is_empty()).await;
        commands.try_send(MicCommand::StopClip).unwrap();
        time::timeout(Duration::from_secs(1), playing.ended())
            .await
            .expect("the clip went on");
        eventually(|| track.muted.load(Ordering::SeqCst)).await;
        let sent = track.sent.lock().unwrap().len();
        time::sleep(Duration::from_millis(1_050)).await;
        assert_eq!(track.sent.lock().unwrap().len(), sent);
        play(&commands, 1).await.ended().await;
        assert_eq!(track.sent.lock().unwrap().len(), sent + 1);
        task.abort();
        input.abort();
    }

    #[tokio::test]
    async fn deafening_stops_the_clip_and_refuses_new_ones() {
        let track = Arc::new(Track::default());
        let (frames, input) = live_microphone();
        let audio = CallAudio {
            muted: true,
            deafened: false,
        };
        let (commands, task) = spawn(
            track.clone(),
            frames,
            None,
            audio,
            Processing::default(),
            async_channel::unbounded().0,
        );

        play(&commands, 500).await;
        eventually(|| !track.sent.lock().unwrap().is_empty()).await;
        commands.try_send(MicCommand::Deafen(true)).unwrap();
        eventually(|| track.muted.load(Ordering::SeqCst)).await;
        let sent = track.sent.lock().unwrap().len();
        let (reply, result) = oneshot::channel();
        commands
            .try_send(MicCommand::Play {
                samples: vec![CLIP; FRAME_SAMPLES],
                local_gain: 1.0,
                reply,
            })
            .unwrap();
        assert!(result.await.unwrap().is_err());
        time::sleep(Duration::from_millis(50)).await;
        assert_eq!(track.sent.lock().unwrap().len(), sent);
        task.abort();
        input.abort();
    }
}
