use std::time::Duration;

use diddy_audio::{Stopped, VoiceRecorder, VoiceRecording};
use diddy_core::{VOICE_MAX_MS, VOICE_MIN_MS, VoiceClip, WAVEFORM_BINS, waveform_from_levels};
use gpui::prelude::*;
use gpui::{Context, EventEmitter, SharedString, Window, div, px};

use crate::components::{IconButton, Tooltip, focus, h_flex, icon};
use crate::icons::Icon;
use crate::media_model::format_duration;
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// How often the timer redraws while recording.
const TICK: Duration = Duration::from_millis(90);

/// Bars of the live waveform.
const LIVE_BARS: usize = 26;

pub enum VoiceEvent {
    /// The user started a recording.
    Started,
    /// The user threw the recording away.
    Discarded,
    /// A finished recording to send to `room_id`.
    Recorded { room_id: String, clip: VoiceClip },
    /// Shown to the user under the composer.
    Failed(String),
}

enum Phase {
    Idle,
    /// Waiting for the microphone to open.
    Starting,
    Recording(VoiceRecorder),
    /// Flushing the encoder before the clip goes out.
    Stopping,
}

pub struct VoiceRecorderButton {
    phase: Phase,
    /// The room the recording belongs to.
    room_id: Option<String>,
    /// Bumped on every start and cancel, so a microphone that opens after
    /// the user gave up is closed again instead of recording.
    generation: u64,
}

impl EventEmitter<VoiceEvent> for VoiceRecorderButton {}

/// Why a recording is not sent: shown under the composer, so a click on
/// Send that sends nothing says so.
pub const TOO_SHORT: &str =
    diddy_i18n::t_mark!("The recording was too short to send. Record a little longer.");

/// Shown in place of the live waveform once the microphone is closed.
const LIMIT_REACHED: &str = diddy_i18n::t_mark!("Time limit reached");
const MICROPHONE_STOPPED: &str = diddy_i18n::t_mark!("Microphone stopped");

/// What the recording pill says about a stopped recording.
pub fn stopped_caption(stopped: &Stopped) -> &'static str {
    diddy_i18n::text(match stopped {
        Stopped::Limit => LIMIT_REACHED,
        Stopped::Microphone(_) => MICROPHONE_STOPPED,
    })
}

/// What is said under the composer the moment a recording stops by itself.
/// The limit needs no more than the pill says.
pub fn stopped_notice(stopped: &Stopped) -> Option<String> {
    match stopped {
        Stopped::Limit => None,
        Stopped::Microphone(error) => Some(
            diddy_i18n::t!(
                "The microphone stopped: {{error}}. You can still send or discard what was recorded.",
                error = error
            )
            .to_owned(),
        ),
    }
}

/// The clip to send for a recording, or [`TOO_SHORT`] for one too short to
/// be meant.
pub fn clip_from_recording(recording: VoiceRecording) -> Result<VoiceClip, &'static str> {
    let duration_ms = u64::try_from(recording.duration.as_millis()).unwrap_or(u64::MAX);
    if duration_ms < VOICE_MIN_MS || recording.bytes.is_empty() {
        return Err(diddy_i18n::text(TOO_SHORT));
    }
    Ok(VoiceClip {
        waveform: waveform_from_levels(&recording.levels, WAVEFORM_BINS),
        bytes: recording.bytes,
        mime_type: recording.mime_type,
        duration_ms,
    })
}

/// The composer notice once the user records or types again: the recording
/// failure shown last is stale then, any other notice stays.
pub fn notice_after_input(
    notice: Option<SharedString>,
    voice_failure: Option<&SharedString>,
) -> Option<SharedString> {
    notice.filter(|notice| voice_failure != Some(notice))
}

impl VoiceRecorderButton {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // A thread was closed while recording in it.
        cx.on_release(|this, cx| {
            if let Phase::Recording(recorder) = std::mem::replace(&mut this.phase, Phase::Idle) {
                cx.background_spawn(async move { drop(recorder) }).detach();
            }
        })
        .detach();
        Self {
            phase: Phase::Idle,
            room_id: None,
            generation: 0,
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Idle) {
            return;
        }
        let Some(room_id) = AppState::global(cx).read(cx).selected_room.clone() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        self.phase = Phase::Starting;
        self.room_id = Some(room_id);
        cx.emit(VoiceEvent::Started);
        // The microphone picked for calls, so the user sets it up once.
        let device = prefs::get(cx).call_devices.microphone.clone();
        let opening = cx.background_spawn(async move {
            VoiceRecorder::start(device.as_deref(), Duration::from_millis(VOICE_MAX_MS))
        });
        cx.spawn(async move |this, cx| {
            let result = opening.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    // Cancelled while opening; dropping the recorder closes it.
                    if let Ok(recorder) = result {
                        cx.background_spawn(async move { drop(recorder) }).detach();
                    }
                    return;
                }
                match result {
                    Ok(recorder) => {
                        this.phase = Phase::Recording(recorder);
                        this.tick(generation, cx);
                    }
                    Err(err) => {
                        this.phase = Phase::Idle;
                        cx.emit(VoiceEvent::Failed(
                            diddy_i18n::t!(
                                "Could not start the recording: {{error}}",
                                error = crate::audio::error_text(&err)
                            )
                            .to_owned(),
                        ));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Redraws the timer while this recording runs.
    fn tick(&self, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let running = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        if this.generation != generation {
                            return false;
                        }
                        let Phase::Recording(recorder) = &this.phase else {
                            return false;
                        };
                        // A stopped recording no longer changes; the redraw
                        // above shows that.
                        let Some(stopped) = recorder.stopped() else {
                            return true;
                        };
                        if let Some(notice) = stopped_notice(&stopped) {
                            cx.emit(VoiceEvent::Failed(notice));
                        }
                        false
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
    }

    /// Whether a recording is starting or running, for Escape to discard.
    pub fn is_recording(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Recording(_))
    }

    /// Whether the recording pill shows.
    pub fn is_active(&self) -> bool {
        matches!(self.phase, Phase::Recording(_) | Phase::Stopping)
    }

    /// Discards the recording, if any.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Idle) {
            return;
        }
        self.generation += 1;
        cx.emit(VoiceEvent::Discarded);
        if let Phase::Recording(recorder) = std::mem::replace(&mut self.phase, Phase::Idle) {
            // Joins the recording thread; keep that off the UI thread.
            cx.background_spawn(async move { drop(recorder) }).detach();
        }
        self.room_id = None;
        cx.notify();
    }

    pub fn room_changed(&mut self, selected: Option<&str>, cx: &mut Context<Self>) {
        if self.room_id.is_some() && self.room_id.as_deref() != selected {
            self.cancel(cx);
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Recording(_)) {
            return;
        }
        let Some(room_id) = self.room_id.take() else {
            return;
        };
        let Phase::Recording(recorder) = std::mem::replace(&mut self.phase, Phase::Stopping) else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        #[cfg(not(target_family = "wasm"))]
        let stopping = cx.background_spawn(async move { recorder.stop() });
        #[cfg(target_family = "wasm")]
        let stopping = recorder.stop();
        cx.spawn(async move |this, cx| {
            let result = stopping.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    // Discarded while the encoder flushed.
                    return;
                }
                this.phase = Phase::Idle;
                match result {
                    Ok(recording) => match clip_from_recording(recording) {
                        Ok(clip) => cx.emit(VoiceEvent::Recorded { room_id, clip }),
                        Err(why) => cx.emit(VoiceEvent::Failed(why.to_owned())),
                    },
                    Err(err) => cx.emit(VoiceEvent::Failed(crate::audio::error_text(&err))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for VoiceRecorderButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (recorder, stopping) = match &self.phase {
            Phase::Idle | Phase::Starting => {
                let this = cx.weak_entity();
                return IconButton::new("voice", Icon::Mic, diddy_i18n::t!("Record voice message"))
                    .disabled(matches!(self.phase, Phase::Starting))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.start(cx)).ok();
                    })
                    .into_any_element();
            }
            Phase::Recording(recorder) => (Some(recorder), false),
            Phase::Stopping => (None, true),
        };
        // At the limit, or when it fails, the microphone is closed; the clip
        // waits to be sent or discarded.
        let stopped = recorder.and_then(VoiceRecorder::stopped);
        let elapsed = recorder.map_or(0, |r| r.elapsed().as_millis() as u64);
        // The most recent loudness, oldest first; quiet bars while it fills.
        let mut levels = recorder.map_or_else(Vec::new, |r| r.recent_levels(LIVE_BARS));
        while levels.len() < LIVE_BARS {
            levels.insert(0, 0.);
        }
        let bar = theme.foreground.opacity(0.55);
        let send = div()
            .id("voice-send")
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SMALL)
            .bg(theme.primary)
            .text_color(theme.primary_foreground)
            .when(stopping, |el| el.opacity(0.5))
            .hover(|el| el.bg(theme.primary_hover))
            .tooltip(move |_, cx| {
                Tooltip::text(
                    if stopping {
                        diddy_i18n::t!("Sending…")
                    } else {
                        diddy_i18n::t!("Send")
                    },
                    cx,
                )
            })
            .child(icon(Icon::Send, px(20.)));
        h_flex()
            .id("voice-recorder")
            .flex_none()
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .bg(theme.foreground.opacity(0.06))
            .child(
                IconButton::new("voice-discard", Icon::Delete, diddy_i18n::t!("Discard"))
                    .danger()
                    .on_click({
                        let this = cx.weak_entity();
                        move |_, _, cx| {
                            this.update(cx, |this, cx| this.cancel(cx)).ok();
                        }
                    }),
            )
            // The red dot says that the microphone is open.
            .when(stopped.is_none(), |el| {
                el.child(
                    div()
                        .size(px(8.))
                        .flex_none()
                        .rounded_full()
                        .bg(theme.danger),
                )
            })
            .child(
                div()
                    .min_w(fs(36.))
                    .flex_none()
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.foreground)
                    .child(format_duration(elapsed)),
            )
            .child(
                h_flex()
                    .w(px(LIVE_BARS as f32 * 5.))
                    .h(px(28.))
                    .flex_none()
                    .gap(px(2.))
                    .justify_end()
                    .map(|el| {
                        if let Some(stopped) = &stopped {
                            return el.justify_center().child(
                                div()
                                    .truncate()
                                    .text_size(fs(font_size::CAPTION))
                                    .text_color(theme.muted_foreground)
                                    .child(stopped_caption(stopped)),
                            );
                        }
                        el.children(levels.into_iter().map(move |level| {
                            // A floor so silence still draws a dot.
                            let height = 3. + level.clamp(0., 1.).sqrt() * 22.;
                            div().w(px(3.)).h(px(height)).rounded_full().bg(bar)
                        }))
                    }),
            )
            .child(
                focus::control(send, &theme)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording(ms: u64) -> VoiceRecording {
        VoiceRecording {
            bytes: vec![1, 2, 3],
            mime_type: "audio/ogg".into(),
            duration: Duration::from_millis(ms),
            levels: vec![0.25, 0.5],
        }
    }

    #[test]
    fn a_new_try_clears_only_the_recording_failure() {
        let failure = SharedString::from("Could not start the recording: no device");
        assert_eq!(
            notice_after_input(Some(failure.clone()), Some(&failure)),
            None
        );
        let other = SharedString::from("Message could not be sent");
        assert_eq!(
            notice_after_input(Some(other.clone()), Some(&failure)),
            Some(other.clone())
        );
        assert_eq!(notice_after_input(Some(other.clone()), None), Some(other));
        assert_eq!(notice_after_input(None, Some(&failure)), None);
    }

    #[test]
    fn a_failed_microphone_is_told_at_once_and_the_limit_only_in_the_pill() {
        let failed = Stopped::Microphone("unplugged".to_owned());
        assert_eq!(stopped_caption(&failed), "Microphone stopped");
        assert_eq!(
            stopped_notice(&failed).as_deref(),
            Some(
                "The microphone stopped: unplugged. You can still send or discard what was recorded."
            )
        );
        assert_eq!(stopped_caption(&Stopped::Limit), "Time limit reached");
        assert_eq!(stopped_notice(&Stopped::Limit), None);
    }

    #[test]
    fn short_slips_are_not_sent() {
        assert_eq!(
            clip_from_recording(recording(VOICE_MIN_MS - 1)),
            Err(diddy_i18n::text(TOO_SHORT))
        );
    }

    #[test]
    fn clip_carries_duration_and_waveform() {
        let clip = clip_from_recording(recording(1_234)).unwrap();
        assert_eq!(clip.duration_ms, 1_234);
        assert_eq!(clip.mime_type, "audio/ogg");
        assert_eq!(clip.waveform.len(), WAVEFORM_BINS);
        assert_eq!(clip.waveform.first(), Some(&512));
        assert_eq!(clip.waveform.last(), Some(&1024));
    }
}
