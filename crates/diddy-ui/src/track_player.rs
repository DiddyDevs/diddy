//! The one audio file or voice message that plays at a time: downloading,
//! decoding, play/pause, seeking, speed and volume, and the timer that keeps
//! the position on screen moving. The views only ask [`playback`] and call
//! the actions here.
//!
//! The sound plays while it downloads and decodes (#640): it starts once
//! half a second is decoded instead of after the whole file.

use std::collections::HashMap;
use std::time::Duration;

use diddy_audio::{PcmFeed, TrackHandle};
use diddy_core::music_card::preview_extension;
use diddy_core::{MediaContent, MediaSourceRef};
use gpui::{App, Global, Task};

use crate::audio::Audio;
use crate::audio_model::{
    Gauge, Shown, at_fraction, decode_hint, known_length, next_rate, shown, start_position,
    start_target, track_length,
};
use crate::state::AppState;
use crate::watchers::{self, Watched};

/// How often the player looks whether the position on screen has changed.
const TICK: Duration = Duration::from_millis(100);
/// How often a starting track looks whether enough sound is decoded.
const START_POLL: Duration = Duration::from_millis(20);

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
    /// The length the message says, while the sound is not decoded yet.
    length: Option<Duration>,
    /// A voice message, which shows bars instead of a slider.
    voice: bool,
    /// The file's size as the message says, see `Core::stream_media`. Not part
    /// of the key: it does not tell one track from another.
    #[cfg(not(target_family = "wasm"))]
    size: Option<u64>,
}

impl Track {
    /// The audio file or voice message of a message.
    pub fn media(media: &MediaContent) -> Self {
        Self {
            key: TrackKey::Media(media.source.clone()),
            hint: decode_hint(&media.filename, media.mimetype.as_deref()),
            length: media.duration_ms.map(Duration::from_millis),
            voice: media.voice.is_some(),
            #[cfg(not(target_family = "wasm"))]
            size: media.size,
        }
    }

    /// The preview of a music card.
    pub fn preview(url: &str) -> Self {
        Self {
            key: TrackKey::Preview(url.to_owned()),
            hint: preview_extension(url).to_owned(),
            length: None,
            voice: false,
            #[cfg(not(target_family = "wasm"))]
            size: None,
        }
    }
}

struct Current {
    source: TrackKey,
    handle: TrackHandle,
    /// The sound as it is decoded; the player owns it alone, so a finished
    /// track does not keep its samples.
    feed: PcmFeed,
    /// The length the message says.
    length: Option<Duration>,
    /// Keeps the download of a message's file going, and says whether the
    /// file turned out to be tampered with.
    download: Option<diddy_core::media_stream::MediaStream>,
    /// How the players draw the position, as far as they were painted.
    gauge: Gauge,
    /// What they showed when last redrawn; `None` after anything else redrew
    /// them.
    drawn: Option<Shown>,
}

impl Current {
    fn duration(&self) -> Duration {
        track_length(self.length, self.feed.length(), self.feed.duration())
    }
}

/// How long a paused audio track keeps its decoded PCM feed and open OS audio
/// stream before being released. Resuming reopens from the media cache on disk.
const KEEP_PAUSED: Duration = Duration::from_secs(60);
/// Upper bound on remembered per-track failure messages.
const MAX_FAILED: usize = 64;

/// Why the file of `download` must not be played any more: it is not what
/// was sent. A download that merely broke off plays what it has.
fn tampered(download: Option<&diddy_core::media_stream::MediaStream>) -> Option<String> {
    let progress = download?.progress();
    progress.error.filter(|_| progress.wrong_hash)
}

struct TrackUi {
    current: Option<Current>,
    loading: Vec<TrackKey>,
    failed: HashMap<TrackKey, String>,
    /// Where a paused track was when its decoder was released so resuming
    /// continues from the same place.
    put_away: Option<(TrackKey, Duration)>,
    putting_away: Option<Task<()>>,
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
            put_away: None,
            putting_away: None,
            rate: 1.0,
            volume: 1.0,
            muted: false,
            scrub: None,
            ticking: false,
        }
    }
}

/// Drops a paused (or finished) audio track when the app is unwatched (tray or
/// idle), freeing its decoded PCM buffer, decoder thread and OS audio stream.
pub(crate) fn release_paused(cx: &mut App) {
    if !cx.has_global::<TrackUi>() {
        return;
    }
    let ui = cx.global_mut::<TrackUi>();
    let should_release = ui
        .current
        .as_ref()
        .is_some_and(|current| current.handle.paused() || current.handle.finished());
    if should_release && let Some(current) = ui.current.take() {
        if !current.handle.finished() {
            ui.put_away = Some((current.source, current.handle.position()));
        }
        current.handle.stop();
        ui.putting_away = None;
        ui.ticking = false;
    }
}

/// Stops and drops the active track on sign-out so no account data or PCM stays
/// pinned.
pub(crate) fn stop_all(cx: &mut App) {
    if !cx.has_global::<TrackUi>() {
        return;
    }
    let ui = cx.global_mut::<TrackUi>();
    if let Some(current) = ui.current.take() {
        current.handle.stop();
    }
    ui.loading.clear();
    ui.failed.clear();
    ui.put_away = None;
    ui.putting_away = None;
    ui.scrub = None;
    ui.ticking = false;
}

fn record_failure(ui: &mut TrackUi, source: TrackKey, error: String) {
    if ui.failed.len() >= MAX_FAILED {
        ui.failed.clear();
    }
    ui.failed.insert(source, error);
}

/// Drops the current track at its end, at once, so that what is held of its
/// samples does not stay in memory. With `no_output` it did not end: nothing
/// played it, or its device went away. Its message says so, and the next click
/// goes on where it was.
fn end_track(ui: &mut TrackUi, no_output: bool) {
    let Some(current) = ui.current.take() else {
        return;
    };
    if no_output {
        ui.put_away = Some((current.source.clone(), current.handle.position()));
        record_failure(
            ui,
            current.source,
            diddy_i18n::t!("Audio output is not available.").to_owned(),
        );
    }
}

fn put_away_later(cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(KEEP_PAUSED).await;
        cx.update(|cx| {
            release_paused(cx);
            cx.refresh_windows();
        });
    });
    cx.default_global::<TrackUi>().putting_away = Some(task);
}

impl Global for TrackUi {}

impl TrackUi {
    fn effective_volume(&self) -> f32 {
        if self.muted { 0. } else { self.volume }
    }

    /// Whether the players of the current track show something else than when
    /// they were last redrawn for it, and remembers what they show now.
    fn changed(&mut self) -> bool {
        let Some(current) = &mut self.current else {
            return false;
        };
        let scrub = self
            .scrub
            .as_ref()
            .filter(|(source, _)| *source == current.source)
            .map(|(_, fraction)| *fraction);
        let now = Some(shown(
            current.gauge,
            current.handle.position(),
            current.duration(),
            scrub,
            current.handle.starting() && !current.handle.paused(),
        ));
        if current.drawn == now {
            return false;
        }
        current.drawn = now;
        true
    }

    /// Call when the players are redrawn for another reason than [`changed`],
    /// which then may not compare with what they showed before.
    ///
    /// [`changed`]: Self::changed
    fn forget_drawn(&mut self) {
        if let Some(current) = &mut self.current {
            current.drawn = None;
        }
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
        // Paused while the output still opens, it shows as paused: the button
        // then says what a click does.
        return if current.handle.starting() && !current.handle.paused() {
            Playback::Loading
        } else {
            Playback::Active {
                position: current.handle.position().min(current.duration()),
                duration: current.duration(),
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

/// Notes that a player painted the slider, ring or bars of `track`, `length`
/// device pixels long.
pub fn painted(track: &Track, length: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if let Some(current) = ui.current.as_mut().filter(|c| c.source == track.key) {
        current.gauge = match current.gauge {
            _ if track.voice => Gauge::Bars,
            Gauge::Bars => Gauge::Bars,
            // The widest of the places that show it.
            Gauge::Line { pixels } => Gauge::Line {
                pixels: pixels.max(length.ceil() as u32),
            },
        };
    }
}

pub fn begin_scrub(source: &TrackKey, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    ui.scrub = Some((source.clone(), fraction));
    ui.forget_drawn();
    cx.refresh_windows();
}

pub fn move_scrub(source: &TrackKey, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if let Some((scrubbed, position)) = &mut ui.scrub
        && scrubbed == source
        && *position != fraction
    {
        *position = fraction;
        // A track that does not play has nothing to compare with.
        if ui.active(source).is_none() || ui.changed() {
            watchers::redraw(Watched::Track, cx);
        }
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
    if let Some(current) = ui.active(&track.key) {
        // Also while the output still opens: the handle keeps the choice.
        if current.handle.paused() {
            current.handle.resume();
            ui.putting_away = None;
            ensure_ticker(cx);
        } else {
            current.handle.pause();
            put_away_later(cx);
        }
        cx.default_global::<TrackUi>().forget_drawn();
        cx.refresh_windows();
        return;
    }
    if ui.loading.contains(&track.key) {
        return;
    }
    start_at(track, None, cx);
}

/// Jumps to `fraction` of the track, starting it if it is not playing.
pub fn seek(track: &Track, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<TrackUi>();
    if let Some(current) = ui.active(&track.key) {
        let target = at_fraction(fraction, current.duration());
        let resumed = !current.handle.paused();
        if current.handle.seek(target) {
            if resumed {
                ensure_ticker(cx);
            }
            cx.default_global::<TrackUi>().forget_drawn();
            cx.refresh_windows();
            return;
        }
    }
    if ui.loading.contains(&track.key) {
        return;
    }
    start_at(track, Some(fraction), cx);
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

/// Starts the track, at `fraction` of its length if given. Only the player
/// owns decoded samples, and only a window of them around the playing (at
/// most 128 MiB for a file that does not say how long it is, 32 MiB else).
/// Replay decodes from the media cache on disk, so finished tracks pin none.
fn start_at(track: &Track, fraction: Option<f32>, cx: &mut App) {
    let resume_at = crate::media_model::take_resume(
        &mut cx.default_global::<TrackUi>().put_away,
        &track.key,
        fraction.is_some(),
    );
    let source = track.key.clone();
    let core = AppState::global(cx).read(cx).core();
    let hint = track.hint.clone();
    let length = track.length;
    // A message's file plays while it downloads; a preview from the web is
    // short and comes whole.
    let opened: anyhow::Result<(Option<_>, Option<_>)> = match &source {
        #[cfg(target_family = "wasm")]
        TrackKey::Media(_) => Ok((
            None::<diddy_core::media_stream::MediaStream>,
            None::<PcmFeed>,
        )),
        #[cfg(not(target_family = "wasm"))]
        TrackKey::Media(media) => core.stream_media(media, track.size).map(|download| {
            let feed = PcmFeed::decode(download.reader(), None, &hint);
            (Some(download), Some(feed))
        }),
        TrackKey::Preview(_) => Ok((None, None)),
    };
    let preview = match &source {
        TrackKey::Preview(url) => Some(core.fetch_music_preview(url.clone())),
        #[cfg(target_family = "wasm")]
        TrackKey::Media(media) => {
            Some(core.fetch_media_source(media.clone(), diddy_core::FetchFormat::File))
        }
        #[cfg(not(target_family = "wasm"))]
        TrackKey::Media(_) => None,
    };
    let ui = cx.default_global::<TrackUi>();
    ui.putting_away = None;
    ui.failed.remove(&source);
    let (download, feed) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            tracing::warn!("playing audio failed: {error:#}");
            record_failure(ui, source, format!("{error:#}"));
            cx.refresh_windows();
            return;
        }
    };
    ui.loading.push(source.clone());
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        let started = async {
            let feed = match (feed, preview) {
                (Some(feed), _) => feed,
                (None, Some(request)) => {
                    let bytes = request.await?;
                    PcmFeed::decode(std::io::Cursor::new(bytes.to_vec()), None, &hint)
                }
                (None, None) => anyhow::bail!("nothing to play"),
            };
            // Until enough is decoded to start (or decoding failed).
            let mut prepared = false;
            loop {
                if let Some(error) = tampered(download.as_ref()) {
                    anyhow::bail!(error);
                }
                // Starting far into a long track: the decoder goes there instead of decoding all
                // that comes before, which for a track of an hour would take minutes.
                let known = known_length(length, feed.length());
                if !prepared
                    && let Some(target) = resume_at.or_else(|| start_target(fraction, known))
                {
                    feed.prepare(target);
                    prepared = true;
                }
                let (decoded, finished) = (feed.duration(), feed.finished());
                if finished && feed.format().is_none() {
                    anyhow::bail!(
                        "{}",
                        feed.error()
                            .unwrap_or_else(|| diddy_i18n::t!("the audio has no samples").into())
                    );
                }
                if let Some(target) = resume_at {
                    if feed.format().is_some() && (decoded >= target || finished || feed.full()) {
                        return anyhow::Ok((feed, target.min(decoded)));
                    }
                } else if let Some(start) =
                    start_position(fraction, known, decoded, finished, feed.full())
                {
                    return anyhow::Ok((feed, start));
                }
                cx.background_executor().timer(START_POLL).await;
            }
        }
        .await;
        cx.update(|cx| {
            let ui = cx.default_global::<TrackUi>();
            // Stopped or started over meanwhile.
            if !ui.loading.contains(&source) {
                return;
            }
            ui.loading.retain(|loading| *loading != source);
            match started {
                Ok((feed, start)) => play(source, feed, start, length, download, cx),
                Err(error) => {
                    tracing::warn!("playing audio failed: {error:#}");
                    // A wrong hash says more than what the decoder made of it.
                    let error = tampered(download.as_ref()).unwrap_or_else(|| format!("{error:#}"));
                    record_failure(ui, source, error);
                    cx.refresh_windows();
                }
            }
        });
    })
    .detach();
}

fn play(
    source: TrackKey,
    feed: PcmFeed,
    start: Duration,
    length: Option<Duration>,
    download: Option<diddy_core::media_stream::MediaStream>,
    cx: &mut App,
) {
    #[cfg(target_family = "wasm")]
    crate::video_player::stop_browser_video(cx);
    let Some(audio) = cx.try_global::<Audio>() else {
        let ui = cx.default_global::<TrackUi>();
        record_failure(
            ui,
            source,
            diddy_i18n::t!("Audio output is not available.").to_owned(),
        );
        cx.refresh_windows();
        return;
    };
    let player = audio.player.clone();
    let ui = cx.default_global::<TrackUi>();
    let handle = player.play_feed(feed.clone(), start, ui.rate);
    handle.set_volume(ui.effective_volume());
    ui.current = Some(Current {
        source,
        handle,
        feed,
        length,
        download,
        gauge: Gauge::Line { pixels: 0 },
        drawn: None,
    });
    ensure_ticker(cx);
    cx.refresh_windows();
}

/// Redraws the players while the track plays, when the position on screen moves.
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
                if let Some(error) = ui
                    .current
                    .as_ref()
                    .and_then(|current| tampered(current.download.as_ref()))
                    && let Some(current) = ui.current.take()
                {
                    tracing::warn!("playing audio failed: {error}");
                    current.handle.stop();
                    ui.failed.insert(current.source, error);
                    ui.ticking = false;
                    cx.refresh_windows();
                    return false;
                }
                match ui.current.as_ref() {
                    Some(current) if !current.handle.finished() => {
                        let checked = current
                            .download
                            .as_ref()
                            .is_none_or(|download| download.progress().done);
                        if current.handle.paused() && checked {
                            // Stop polling while paused; resuming restarts the ticker.
                            ui.ticking = false;
                            return false;
                        }
                        if !current.handle.paused() && ui.changed() {
                            watchers::redraw(Watched::Track, cx);
                        }
                        true
                    }
                    Some(current) => {
                        let no_output = current.handle.unavailable();
                        end_track(ui, no_output);
                        ui.ticking = false;
                        // One more redraw after the end shows the idle state.
                        cx.refresh_windows();
                        false
                    }
                    None => {
                        ui.ticking = false;
                        false
                    }
                }
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(key: &TrackKey) -> TrackUi {
        TrackUi {
            current: Some(Current {
                source: key.clone(),
                handle: TrackHandle::default(),
                feed: PcmFeed::decode(std::io::Cursor::new(Vec::new()), None, ""),
                length: None,
                download: None,
                gauge: Gauge::Bars,
                drawn: None,
            }),
            ..TrackUi::default()
        }
    }

    #[test]
    fn a_track_is_redrawn_when_what_it_shows_changes() {
        let key = TrackKey::Preview("https://example.org/a.mp3".into());
        let mut ui = playing(&key);
        assert!(ui.changed());
        assert!(!ui.changed());
        // A drag that ends where the last redraw was, after `begin_scrub` drew
        // another place in between.
        ui.forget_drawn();
        assert!(ui.changed());
    }

    #[test]
    fn a_track_that_nothing_plays_says_so_instead_of_ending() {
        let key = TrackKey::Preview("https://example.org/a.mp3".into());

        let mut ui = playing(&key);
        end_track(&mut ui, false);
        assert!(ui.current.is_none());
        assert!(ui.failed.is_empty());
        assert!(ui.put_away.is_none());

        let mut ui = playing(&key);
        end_track(&mut ui, true);
        assert!(ui.current.is_none());
        assert_eq!(
            ui.failed.get(&key).map(String::as_str),
            Some("Audio output is not available.")
        );
        assert_eq!(ui.put_away, Some((key, Duration::ZERO)));
    }
}
