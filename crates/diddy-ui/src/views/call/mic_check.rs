//! "Check microphone" before joining: a level meter that moves while one
//! speaks. The microphone only opens when it is asked for, never by looking at
//! a room with a call, and nothing of it is kept.

use std::time::Duration;

use diddy_audio::VoiceRecorder;
use gpui::prelude::*;
use gpui::{Context, Task, Window, div, px};

use crate::components::{Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// The recorder measures the level this often.
const TICK: Duration = Duration::from_millis(100);
/// Nobody checks longer, and a forgotten check closes the microphone.
const LONGEST: Duration = Duration::from_secs(60);
const BARS: usize = 24;
/// Quieter than this for so many ticks: we ask whether it is the right one.
const SILENCE: f32 = 0.03;
const SILENT_TICKS: usize = 30;

enum Check {
    Opening,
    Open(VoiceRecorder),
    /// The time is over, or the microphone went away.
    Over,
    Failed,
}

pub(super) struct MicCheck {
    check: Check,
    ticks: usize,
    loudest: f32,
    _running: Task<()>,
}

/// How many of `bars` are lit at `level` (0 to 1): quiet speech should
/// already move it.
fn lit(level: f32, bars: usize) -> usize {
    if !level.is_finite() || level <= 0.01 {
        return 0;
    }
    (level.min(1.).sqrt() * bars as f32).ceil() as usize
}

fn sounds_silent(ticks: usize, loudest: f32) -> bool {
    ticks >= SILENT_TICKS && loudest < SILENCE
}

impl MicCheck {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let device = settings::get(cx).call_devices.microphone.clone();
        let opening =
            cx.background_spawn(async move { VoiceRecorder::start(device.as_deref(), LONGEST) });
        let running = cx.spawn(async move |this, cx| {
            let opened = opening.await;
            let open = opened.is_ok();
            let shown = this.update(cx, |this, cx| {
                this.check = match opened {
                    Ok(recorder) => Check::Open(recorder),
                    Err(error) => {
                        tracing::warn!("the microphone check failed: {error:#}");
                        Check::Failed
                    }
                };
                cx.notify();
            });
            while open && shown.is_ok() {
                cx.background_executor().timer(TICK).await;
                if !this.update(cx, Self::tick).unwrap_or(false) {
                    break;
                }
            }
        });
        // Closing the microphone waits for its thread.
        cx.on_release(|this, cx| {
            if let Check::Open(recorder) = std::mem::replace(&mut this.check, Check::Over) {
                cx.background_spawn(async move { drop(recorder) }).detach();
            }
        })
        .detach();
        Self {
            check: Check::Opening,
            ticks: 0,
            loudest: 0.,
            _running: running,
        }
    }

    /// Whether the check goes on.
    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        cx.notify();
        let Check::Open(recorder) = &self.check else {
            return false;
        };
        self.ticks += 1;
        self.loudest = self.loudest.max(level(recorder));
        if recorder.stopped().is_some() {
            self.check = Check::Over;
            return false;
        }
        true
    }
}

fn level(recorder: &VoiceRecorder) -> f32 {
    recorder.recent_levels(1).first().copied().unwrap_or(0.)
}

impl Render for MicCheck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let meter = |level: f32| {
            let lit = lit(level, BARS);
            h_flex()
                .gap(px(3.))
                .h(px(12.))
                .children((0..BARS).map(move |bar| {
                    div().w(px(4.)).h_full().rounded_full().bg(if bar < lit {
                        theme.success
                    } else {
                        theme.foreground.opacity(0.14)
                    })
                }))
        };
        let (body, note) = match &self.check {
            Check::Opening => (Spinner::new().size(px(14.)).into_any_element(), None),
            Check::Open(recorder) => (
                meter(level(recorder)).into_any_element(),
                Some(if sounds_silent(self.ticks, self.loudest) {
                    diddy_i18n::t!("Nothing to hear yet. Is the right microphone chosen?")
                        .to_owned()
                } else {
                    diddy_i18n::t!("Say something: the bar moves when we hear you.").to_owned()
                }),
            ),
            Check::Over => (
                meter(0.).into_any_element(),
                Some(diddy_i18n::t!("The check is over.").to_owned()),
            ),
            Check::Failed => (
                icon(Icon::Warning, px(16.))
                    .color(cx.theme().warning)
                    .into_any_element(),
                Some(
                    diddy_i18n::t!("The microphone does not open. Another app may be using it")
                        .to_owned(),
                ),
            ),
        };
        v_flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .max_w_full()
            .rounded(radius::CONTROL)
            .bg(cx.theme().background.opacity(0.7))
            .child(body)
            .children(note.map(|note| {
                div()
                    .max_w_full()
                    .text_center()
                    .text_size(fs(font_size::CAPTION))
                    .text_color(cx.theme().foreground.opacity(0.75))
                    .child(note)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_speech_moves_the_meter() {
        assert_eq!(lit(0., BARS), 0);
        assert_eq!(lit(f32::NAN, BARS), 0);
        assert!(lit(0.05, BARS) >= 5);
        assert_eq!(lit(1., BARS), BARS);
        assert_eq!(lit(3., BARS), BARS);
    }

    #[test]
    fn silence_is_noticed_after_a_while() {
        assert!(!sounds_silent(5, 0.));
        assert!(sounds_silent(SILENT_TICKS, 0.));
        assert!(!sounds_silent(400, 0.4), "they spoke before");
    }
}
