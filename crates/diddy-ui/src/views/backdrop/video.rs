//! Window-local background playback. Decoding runs off the UI thread, and
//! only the backdrop is invalidated when a new frame is due.

use std::sync::Arc;
use web_time::{Duration, Instant};

use anyhow::{Result, ensure};
use diddy_audio::{PcmFeed, TrackHandle};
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

impl Video {
    pub(super) fn into_frame(self) -> Option<Arc<RenderImage>> {
        self.frame
    }
}

struct Player {
    stream: VideoStream,
    queue: FrameQueue,
    clock: PlaybackClock,
    /// The sound as it is decoded, only while the background is not muted.
    feed: Option<PcmFeed>,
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

/// The sound of a background, decoded as it plays: only a part of a long one is kept (#836).
fn background_sound(path: &str) -> Result<PcmFeed> {
    Ok(PcmFeed::decode(open_background(path)?, None, "mp4"))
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
            feed: None,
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
        } else if let Some(feed) = &self.feed
            // Not decoded yet (or a silent file): a later tick looks again.
            && feed.format().is_some()
            && let Some(audio) = cx.try_global::<Audio>()
        {
            self.sound = Some(audio.player.play_background(
                feed.clone(),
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
        }
        // The sound starts again with the loop, and joins once some of it is decoded.
        if self.sound.is_none() {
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
        // Most backgrounds are muted. Only decode the sound on demand and
        // let it go on mute or while the window is inactive.
        if chosen.volume == 0. || !active {
            video.audio_load = None;
            player.feed = None;
        } else if active && video.audio_load.is_none() {
            let path = video.path.clone();
            video.audio_load = Some(cx.spawn(async move |this, cx| {
                let feed = cx
                    .background_spawn(async move { background_sound(&path) })
                    .await
                    .inspect_err(|err| {
                        tracing::warn!("Could not play the background's sound: {err:#}");
                    })
                    .ok();
                let _ = this.update(cx, |this, cx| {
                    if let Some(player) = this.video.as_mut().and_then(|v| v.player.as_mut()) {
                        if let Some(feed) = &feed {
                            feed.prepare(player.clock.position(Instant::now()));
                        }
                        player.feed = feed;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 8 kHz mono WAV of `samples` silent 8-bit samples, without writing them out.
    fn long_wav(path: &std::path::Path, samples: u32) {
        let mut header = Vec::new();
        header.extend_from_slice(b"RIFF");
        header.extend_from_slice(&(36 + samples).to_le_bytes());
        header.extend_from_slice(b"WAVEfmt ");
        header.extend_from_slice(&16u32.to_le_bytes());
        header.extend_from_slice(&1u16.to_le_bytes()); // PCM
        header.extend_from_slice(&1u16.to_le_bytes()); // mono
        header.extend_from_slice(&8000u32.to_le_bytes());
        header.extend_from_slice(&8000u32.to_le_bytes()); // bytes per second
        header.extend_from_slice(&1u16.to_le_bytes()); // bytes per frame
        header.extend_from_slice(&8u16.to_le_bytes()); // bits
        header.extend_from_slice(b"data");
        header.extend_from_slice(&samples.to_le_bytes());
        std::fs::write(path, &header).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_len(header.len() as u64 + u64::from(samples))
            .unwrap();
    }

    #[test]
    fn a_sound_too_long_to_decode_whole_plays_to_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.mp4");
        // More than a whole decoded track may have; the content tells the format.
        let samples = diddy_audio::MAX_TRACK_SAMPLES as u32 + 80_000;
        long_wav(&path, samples);

        let feed = background_sound(path.to_str().unwrap()).unwrap();
        let near_end = Duration::from_secs(u64::from(samples / 8000) - 2);
        feed.prepare(near_end);
        let deadline = Instant::now() + Duration::from_secs(120);
        while !(feed.finished() && feed.duration() > near_end) {
            assert!(Instant::now() < deadline, "{:?}", feed.error());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(feed.error(), None);
    }
}
