//! Window-local background playback. Decoding runs off the UI thread, and
//! only the backdrop is invalidated when a new frame is due.

use std::io::Read as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use diddy_audio::{TrackHandle, TrackPcm, decode_track};
use diddy_video::{FrameQueue, PlaybackClock, VideoFile, VideoStream};
use gpui::prelude::*;
use gpui::{App, Context, RenderImage, Task, Window};

use super::BackdropView;
use crate::audio::Audio;
use crate::background_model::AppBackground;
use crate::video_player::to_image;

/// Keep frame conversion, atlas uploads and repaints bounded even with a
/// 4K source. A background does not need the message player's full rate.
const MAX_SIZE: (u32, u32) = (854, 480);
const INTERVAL: Duration = Duration::from_millis(80);
/// VideoFile holds the file in memory and the audio decoder may copy it.
const MAX_BYTES: u64 = 128 * 1024 * 1024;

struct VideoError {
    path: String,
    message: String,
}

impl gpui::Global for VideoError {}

pub(crate) fn video_error<'a>(path: Option<&str>, cx: &'a App) -> Option<&'a str> {
    let error = cx.try_global::<VideoError>()?;
    (path == Some(error.path.as_str())).then_some(&error.message)
}

pub(super) struct Video {
    path: String,
    frame: Option<Arc<RenderImage>>,
    player: Option<Player>,
    _load: Task<()>,
    ticker: Option<Task<()>>,
}

struct Player {
    stream: VideoStream,
    queue: FrameQueue,
    clock: PlaybackClock,
    pcm: Option<TrackPcm>,
    sound: Option<TrackHandle>,
}

impl Player {
    fn open(path: &str) -> Result<Self> {
        ensure!(std::fs::metadata(path)?.is_file(), "Choose a regular file.");
        let file = std::fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "The video exceeds 128 MiB."
        );
        let bytes = Arc::new(bytes);
        let file = VideoFile::open(bytes.clone())?;
        ensure!(!file.info().duration.is_zero(), "The video is empty.");
        let stream = VideoStream::start_sampled(file, Duration::ZERO, MAX_SIZE, INTERVAL)?;
        let pcm = decode_track(&bytes, "mp4").ok();
        Ok(Self {
            stream,
            queue: FrameQueue::default(),
            clock: PlaybackClock::paused_at(Duration::ZERO),
            pcm,
            sound: None,
        })
    }

    fn set_playing(&mut self, active: bool, volume: f32, cx: &App) {
        let now = Instant::now();
        if active {
            self.clock.resume(now);
        } else {
            self.clock.pause(now);
        }
        if !active || volume == 0. {
            self.sound = None;
        } else if let Some(sound) = &self.sound {
            sound.set_volume(volume);
        } else if let Some(pcm) = &self.pcm
            && let Some(audio) = cx.try_global::<Audio>()
            && self.clock.position(now) < pcm.duration()
        {
            self.sound = Some(audio.player.play_background(
                pcm.clone(),
                self.clock.position(now),
                volume,
            ));
        }
    }

    fn advance(&mut self, now: Instant, volume: f32, cx: &App) -> Option<Arc<RenderImage>> {
        let mut position = self.clock.position(now);
        while self.queue.len() < 4 {
            let Some(frame) = self.stream.try_frame() else {
                break;
            };
            self.queue.push(frame);
        }
        let due = self.queue.take_due(position).and_then(to_image);
        if position >= self.stream.info().duration
            && self.stream.decoded_all()
            && self.queue.is_empty()
        {
            position = Duration::ZERO;
            self.clock.seek(position, now);
            self.stream.seek(position);
            self.sound = None;
            self.set_playing(true, volume, cx);
        }
        due
    }
}

impl BackdropView {
    pub(super) fn video_frame(
        &mut self,
        chosen: &AppBackground,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if self.video.as_ref().map(|video| &video.path) != chosen.video.as_ref() {
            if let Some(frame) = self.video.take().and_then(|video| video.frame) {
                let _ = window.drop_image(frame);
            }
            if cx.has_global::<VideoError>() {
                cx.remove_global::<VideoError>();
            }
            let path = chosen.video.clone()?;
            let source = path.clone();
            let load = cx.spawn(async move |this, cx| {
                let result = cx
                    .background_spawn(async move { Player::open(&source) })
                    .await;
                this.update(cx, |this, cx| {
                    let Some(video) = &mut this.video else { return };
                    match result {
                        Ok(player) => video.player = Some(player),
                        Err(err) => {
                            tracing::warn!("Could not play the background video: {err:#}");
                            cx.set_global(VideoError {
                                path: video.path.clone(),
                                message: format!("Could not play this video. {err:#}"),
                            });
                            cx.refresh_windows();
                        }
                    }
                    cx.notify();
                })
                .ok();
            });
            self.video = Some(Video {
                path,
                frame: None,
                player: None,
                _load: load,
                ticker: None,
            });
        }
        let video = self.video.as_mut()?;
        let player = video.player.as_mut()?;
        let active = window.is_window_active();
        player.set_playing(active, chosen.volume, cx);
        if !active {
            video.ticker = None;
        } else if video.ticker.is_none() {
            video.ticker = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(INTERVAL).await;
                    let Ok(()) = this.update_in(cx, |this, window, cx| {
                        let Some(video) = &mut this.video else { return };
                        let Some(player) = &mut video.player else {
                            return;
                        };
                        if let Some(frame) = player.advance(Instant::now(), this.volume, cx) {
                            if let Some(old) = video.frame.replace(frame) {
                                let _ = window.drop_image(old);
                            }
                            cx.notify();
                        }
                    }) else {
                        break;
                    };
                }
            }));
        }
        video.frame.clone()
    }
}
