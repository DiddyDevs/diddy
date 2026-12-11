//! The one audio file or voice message that plays at a time: downloading,
//! decoding, play/pause, seeking, speed and volume, and the timer that keeps
//! the position on screen moving. The views only ask [`playback`] and call
//! the actions here.

use std::collections::HashMap;
use std::time::Duration;

use diddy_audio::{TrackHandle, TrackPcm, decode_track};
use diddy_core::music_card::preview_extension;
use diddy_core::{FetchFormat, MediaContent, MediaSourceRef};
use gpui::{App, AppContext as _, Global};

use crate::audio::Audio;
use crate::audio_model::{at_fraction, decode_hint, next_rate};
use crate::state::AppState;

/// Decoded tracks kept so playing one again does not decode it again.
const KEPT_TRACKS: usize = 3;
/// How often the position on screen is refreshed while playing.
const TICK: Duration = Duration::from_millis(100);

/// What plays: a file of a message, or a song preview from the web.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TrackKey {
    Media(MediaSourceRef),
    /// The https address of a music card's preview.
    Preview(String),
}

/// A track to play and how to find its format.
#[derive(Clone, Debug)]
pub struct Track {
    pub key: TrackKey,
    hint: String,
}

impl Track {
    /// The audio file or voice message of a message.
    pub fn media(media: &MediaContent) -> Self {
        Self {
            key: TrackKey::Media(media.source.clone()),
            hint: decode_hint(&media.filename, media.mimetype.as_deref()),
        }
    }

    /// The preview of a music card.
    pub fn preview(url: &str) -> Self {
        Self {
            key: TrackKey::Preview(url.to_owned()),
            hint: preview_extension(url).to_owned(),
        }
    }
}

struct Current {
    source: TrackKey,
    handle: TrackHandle,
    duration: Duration,
}

struct TrackUi {
    current: Option<Current>,
    loading: Vec<TrackKey>,
    failed: HashMap<TrackKey, String>,
    /// Most recently used last.
    decoded: Vec<(TrackKey, TrackPcm)>,
    /// One speed for all voice messages.
    rate: f32,
    volume: f32,
    muted: bool,
    /// A bar being dragged: which track and where the pointer is.
    scrub: Option<(TrackKey, f32)>,
    ticking: bool,
}

impl Default for TrackUi {
    fn default() -> Self {
        Self {
            current: None,
            loading: Vec::new(),
            failed: HashMap::new(),
            decoded: Vec::new(),
            rate: 1.0,
            volume: 1.0,
            muted: false,
            scrub: None,
            ticking: false,
        }
    }
}

impl Global for TrackUi {}

impl TrackUi {
    fn effective_volume(&self) -> f32 {
        if self.muted { 0. } else { self.volume }
    }

    /// The current track if it is `source` and has not ended.
    fn active(&self, source: &TrackKey) -> Option<&Current> {
        self.current
            .as_ref()
            .filter(|current| &current.source == source && !current.handle.finished())
    }
}

/// What the player of one message shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Playback {
    /// Nothing started, or played to the end.
    Idle,
    /// Downloading and decoding.
    Loading,
    Failed(String),
    Active {
        position: Duration,
        duration: Duration,
        paused: bool,
    },
}

pub fn playback(source: &TrackKey, cx: &mut App) -> Playback {
    let ui = cx.default_global::<TrackUi>();
    if let Some(current) = ui.active(source) {
        return if current.handle.starting() {
            Playback::Loading
        } else {
            Playback::Active {
                position: current.handle.position().min(current.duration),
                duration: current.duration,
                paused: current.handle.paused(),
            }
        };
    }
    if ui.loading.contains(source) {
        return Playback::Loading;
    }
    match ui.failed.get(source) {
        Some(error) => Playback::Failed(error.clone()),
        None => Playback::Idle,
    }
}

/// The speed of voice messages.
pub fn rate(cx: &mut App) -> f32 {
    cx.default_global::<TrackUi>().rate
}

/// `(volume 0..1, muted)` of audio files.
pub fn volume(cx: &mut App) -> (f32, bool) {
    let ui = cx.default_global::<TrackUi>();
    (ui.volume, ui.muted)
}

/// Where a dragged bar of this track is, 0..1, while the pointer is down.
pub fn scrubbing(source: &TrackKey, cx: &mut App) -> Option<f32> {
    cx.default_global::<TrackUi>()
        .scrub
        .as_ref()
        .filter(|(scrubbed, _)| scrubbed == source)
        .map(|(_, fraction)| *fraction)
}

pub fn begin_scrub(source: &TrackKey, fraction: f32, cx: &mut App) {
    cx.default_global::<TrackUi>().scrub = Some((source.clone(), fraction));
    cx.refresh_windows();
}

pub fn move_scrub(source: &TrackKey, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if let Some((scrubbed, position)) = &mut ui.scrub
        && scrubbed == source
    {
        *position = fraction;
        cx.refresh_windows();
    }
}

/// Lets go of the bar and jumps to where it was dropped.
pub fn end_scrub(track: &Track, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if ui
        .scrub
        .take()
        .is_some_and(|(source, _)| source == track.key)
    {
        seek(track, fraction, cx);
    }
}

/// Plays, pauses or resumes the message's track.
pub fn toggle(track: &Track, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if let Some(current) = ui.active(&track.key)
        && !current.handle.starting()
    {
        if current.handle.paused() {
            current.handle.resume();
        } else {
            current.handle.pause();
        }
        cx.refresh_windows();
        return;
    }
    if ui.loading.contains(&track.key) {
        return;
    }
    start(track, None, cx);
}

/// Jumps to `fraction` of the track, starting it if it is not playing.
pub fn seek(track: &Track, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if let Some(current) = ui.active(&track.key) {
        let target = at_fraction(fraction, current.duration);
        if current.handle.seek(target) {
            cx.refresh_windows();
            return;
        }
    }
    if ui.loading.contains(&track.key) {
        return;
    }
    start(track, Some(fraction), cx);
}

/// Steps the speed of voice messages: 1×, 1.5×, 2×.
pub fn cycle_rate(cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    ui.rate = next_rate(ui.rate);
    let rate = ui.rate;
    if let Some(current) = &ui.current {
        current.handle.set_speed(rate);
    }
    cx.refresh_windows();
}

pub fn set_volume(volume: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    ui.volume = volume.clamp(0., 1.);
    ui.muted = false;
    apply_volume(ui);
    cx.refresh_windows();
}

pub fn toggle_mute(cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    ui.muted = !ui.muted;
    apply_volume(ui);
    cx.refresh_windows();
}

fn apply_volume(ui: &TrackUi) {
    if let Some(current) = &ui.current {
        current.handle.set_volume(ui.effective_volume());
    }
}

/// Starts the track, at `fraction` of its length if given. Downloads and
/// decodes first if that has not happened yet.
fn start(track: &Track, fraction: Option<f32>, cx: &mut App) {
    let source = track.key.clone();
    let ui = cx.default_global::<TrackUi>();
    ui.failed.remove(&source);
    if let Some(index) = ui.decoded.iter().position(|(kept, _)| *kept == source) {
        let entry = ui.decoded.remove(index);
        let pcm = entry.1.clone();
        ui.decoded.push(entry);
        play(source, pcm, fraction, cx);
        return;
    }
    ui.loading.push(source.clone());
    let core = AppState::global(cx).read(cx).core();
    let request = match &source {
        TrackKey::Media(media) => core.fetch_media_source(media.clone(), FetchFormat::File),
        TrackKey::Preview(url) => core.fetch_music_preview(url.clone()),
    };
    let hint = track.hint.clone();
    cx.spawn(async move |cx| {
        let decoded = async {
            let bytes = request.await?;
            cx.background_spawn(async move { decode_track(&bytes, &hint) })
                .await
        }
        .await;
        cx.update(|cx| {
            let ui = cx.default_global::<TrackUi>();
            ui.loading.retain(|loading| *loading != source);
            match decoded {
                Ok(pcm) => {
                    ui.decoded.retain(|(kept, _)| *kept != source);
                    ui.decoded.push((source.clone(), pcm.clone()));
                    if ui.decoded.len() > KEPT_TRACKS {
                        ui.decoded.remove(0);
                    }
                    play(source, pcm, fraction, cx);
                }
                Err(error) => {
                    tracing::warn!("playing audio failed: {error:#}");
                    ui.failed.insert(source, format!("{error:#}"));
                    cx.refresh_windows();
                }
            }
        });
    })
    .detach();
}

fn play(source: TrackKey, pcm: TrackPcm, fraction: Option<f32>, cx: &mut App) {
    let Some(audio) = cx.try_global::<Audio>() else {
        let ui = cx.default_global::<TrackUi>();
        ui.failed
            .insert(source, "Audio output is not available.".to_owned());
        cx.refresh_windows();
        return;
    };
    let player = audio.player.clone();
    let duration = pcm.duration();
    let ui = cx.default_global::<TrackUi>();
    let start = fraction.map_or(Duration::ZERO, |f| at_fraction(f, duration));
    let handle = player.play_track(pcm, start, ui.rate);
    handle.set_volume(ui.effective_volume());
    ui.current = Some(Current {
        source,
        handle,
        duration,
    });
    ensure_ticker(cx);
    cx.refresh_windows();
}

/// Keeps redrawing while the track plays, so the position moves.
fn ensure_ticker(cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if std::mem::replace(&mut ui.ticking, true) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            let keep_going = cx.update(|cx| {
                let ui = cx.default_global::<TrackUi>();
                let playing = ui
                    .current
                    .as_ref()
                    .is_some_and(|current| !current.handle.finished());
                if !playing {
                    ui.ticking = false;
                }
                // One more redraw after the end shows the idle state.
                cx.refresh_windows();
                playing
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}
