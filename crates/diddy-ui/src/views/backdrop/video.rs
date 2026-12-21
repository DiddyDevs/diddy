//! Window-local background playback. Decoding runs off the UI thread, and
//! only the backdrop is invalidated when a new frame is due.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use diddy_audio::{TrackHandle, TrackPcm, decode_mp4_audio};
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
/// Keep the same size limit for local backgrounds.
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
    audio_load: Option<Task<()>>,
    ticker: Option<Task<()>>,
}

struct Player {
    stream: VideoStream,
    queue: FrameQueue,
    clock: PlaybackClock,
    pcm: Option<TrackPcm>,
    sound: Option<TrackHandle>,
}

fn open_background(path: &str) -> Result<std::fs::File> {
    let metadata = std::fs::metadata(path)?;
    ensure!(metadata.is_file(), diddy_i18n::t!("Choose a regular file."));
    ensure!(
        metadata.len() <= MAX_BYTES,
        diddy_i18n::t!("The video exceeds 128 MiB.")
    );
    Ok(std::fs::File::open(path)?)
}

impl Player {
    fn open(path: &str) -> Result<Self> {
        let file = VideoFile::from_file(open_background(path)?)?;
        ensure!(
            !file.info().duration.is_zero(),
            diddy_i18n::t!("The video is empty.")
        );
        let stream = VideoStream::start_sampled(file, Duration::ZERO, MAX_SIZE, INTERVAL)?;
        Ok(Self {
            stream,
            queue: FrameQueue::default(),
            clock: PlaybackClock::paused_at(Duration::ZERO),
            pcm: None,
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
        while self.queue.len() < 2 {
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
                                message: diddy_i18n::t!(
                                    "Could not play this video. {{error}}",
                                    error = format!("{:#}", err)
                                ),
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
                audio_load: None,
                ticker: None,
            });
        }
        let video = self.video.as_mut()?;
        let player = video.player.as_mut()?;
        let active = window.is_window_active();
        // Most backgrounds are muted. Only decode PCM on demand and let
        // it go on mute. A completed task also remembers a silent file.
        if chosen.volume == 0. {
            video.audio_load = None;
            player.pcm = None;
        } else if active && video.audio_load.is_none() {
            let path = video.path.clone();
            video.audio_load = Some(cx.spawn(async move |this, cx| {
                let pcm = cx
                    .background_spawn(async move {
                        open_background(&path).and_then(decode_mp4_audio).ok()
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(player) = this.video.as_mut().and_then(|v| v.player.as_mut()) {
                        player.pcm = pcm;
                        cx.notify();
                    }
                });
            }));
        }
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
