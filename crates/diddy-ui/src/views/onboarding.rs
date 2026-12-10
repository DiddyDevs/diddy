//! The "Welcome to Diddy" guide a new account sees over Home, like the
//! previous client's `DiddyOnboarding`: four steps with Skip, Back,
//! Next/Finish and step dots. Finishing, skipping or Escape remember it per
//! account in `onboarding.json`, so it shows once.

use diddy_core::{Onboarding, SessionState};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, SharedString, Window, div,
    hsla, px, relative,
};

use super::settings::OpenProfileSettings;
use crate::components::{Button, h_flex, v_flex};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, radius};

/// What one step of the guide shows; the text is the previous client's.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub title: &'static str,
    /// The first step's title is larger (folds `H3` instead of `H4`).
    pub large_title: bool,
    pub intro: Option<&'static str>,
    /// Numbered rows: a short title and a line under it.
    pub bullets: &'static [(&'static str, &'static str)],
    /// A framed note instead of a list.
    pub notice: Option<&'static str>,
    /// The step opens the profile settings with this label.
    pub profile_button: Option<&'static str>,
}

pub(crate) const STEPS: [Step; 4] = [
    Step {
        title: "Welcome to Diddy",
        large_title: true,
        intro: Some("Diddy is a Matrix client with a few extras on top. Here is what you get:"),
        bullets: &[
            (
                "Profiles with style",
                "Name fonts, colors, effects and badges that other Diddy users can see.",
            ),
            (
                "Soundboard and better calls",
                "Play sounds in calls, share your screen and pick your devices more easily.",
            ),
            ("Themes", "Make the app look the way you like."),
        ],
        notice: None,
        profile_button: None,
    },
    Step {
        title: "Join a Diddy server",
        large_title: false,
        intro: Some(
            "On Diddy-ready servers an admin creates a hidden room called Diddy Options. \
             Ask your admin, or create it yourself in Settings > Profile.",
        ),
        bullets: &[],
        notice: None,
        profile_button: Some("Open Profile settings"),
    },
    Step {
        title: "Make it yours",
        large_title: false,
        intro: None,
        bullets: &[],
        notice: Some(
            "Your name style and status are shared through a Diddy room. Join a Diddy server \
             first (previous step), then come back here or open Settings > Profile any time.",
        ),
        profile_button: None,
    },
    Step {
        title: "Calls & sound",
        large_title: false,
        intro: None,
        bullets: &[
            (
                "Music sounds glitchy?",
                "Voice processing is made for speech. Settings > General > Calls explains how \
                 to turn it off for music.",
            ),
            (
                "Pick your devices",
                "Next to the microphone and headphones buttons in a call you can choose the \
                 device.",
            ),
            (
                "Soundboard",
                "Open the soundboard in a call to play short sounds for everyone.",
            ),
        ],
        notice: None,
        profile_button: None,
    },
];

pub(crate) const LAST_STEP: usize = STEPS.len() - 1;

/// The step after Back.
pub(crate) fn back(step: usize) -> usize {
    step.saturating_sub(1)
}

/// The step after Next; `None` on the last one, where the button finishes.
pub(crate) fn next(step: usize) -> Option<usize> {
    (step < LAST_STEP).then_some(step + 1)
}

/// The main button's label.
pub(crate) fn primary_label(step: usize) -> &'static str {
    if step < LAST_STEP { "Next" } else { "Finish" }
}

/// The guide shows once the account's state is read, until it is done.
pub(crate) fn shows_guide(state: Option<&Onboarding>) -> bool {
    state.is_some_and(|state| !state.done)
}

pub struct OnboardingGuide {
    state: Entity<AppState>,
    /// The account the guide was read for, so that switching accounts reads
    /// the other account's file.
    user_id: Option<String>,
    /// `None` until read; the guide stays hidden meanwhile.
    onboarding: Option<Onboarding>,
    step: usize,
    focus: FocusHandle,
}

impl OnboardingGuide {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe_in(&state, window, |this, _, window, cx| {
            this.sync_account(window, cx)
        })
        .detach();
        let mut guide = Self {
            state,
            user_id: None,
            onboarding: None,
            step: 0,
            focus: cx.focus_handle(),
        };
        guide.sync_account(window, cx);
        guide
    }

    fn sync_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let user_id = match &self.state.read(cx).session {
            SessionState::LoggedIn { user_id, .. } => Some(user_id.clone()),
            _ => None,
        };
        if user_id == self.user_id {
            return;
        }
        self.user_id = user_id.clone();
        self.onboarding = None;
        self.step = 0;
        cx.notify();
        if user_id.is_none() {
            return;
        }
        let read = self.state.read(cx).core().onboarding();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(onboarding) = read.await else { return };
            this.update_in(cx, |this, window, cx| {
                if this.user_id != user_id {
                    return;
                }
                let show = shows_guide(Some(&onboarding));
                this.onboarding = Some(onboarding);
                if show {
                    // Escape needs the focus.
                    window.focus(&this.focus, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Skip, Finish and Escape: the guide does not come back by itself.
    fn finish(&mut self, cx: &mut Context<Self>) {
        let Some(onboarding) = self.onboarding.as_mut() else {
            return;
        };
        onboarding.finish();
        let save = self
            .state
            .read(cx)
            .core()
            .save_onboarding(onboarding.clone());
        cx.background_spawn(async move {
            if let Err(err) = save.await {
                tracing::warn!("saving the onboarding state failed: {err:#}");
            }
        })
        .detach();
        cx.notify();
    }

    fn go(&mut self, step: usize, cx: &mut Context<Self>) {
        self.step = step.min(LAST_STEP);
        cx.notify();
    }
}

impl Render for OnboardingGuide {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !shows_guide(self.onboarding.as_ref()) {
            return div().into_any_element();
        }
        let theme = cx.theme().clone();
        let step = self.step;
        let content = step_body(&STEPS[step], &theme);

        let dots = h_flex().gap(px(6.)).children((0..STEPS.len()).map(|index| {
            let active = index == step;
            div()
                .h(px(8.))
                .w(px(if active { 22. } else { 8. }))
                .rounded_full()
                .bg(if active {
                    theme.primary
                } else {
                    theme.surface_variant_line
                })
        }));

        let footer =
            h_flex()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .pt(px(12.))
                .px(px(24.))
                .pb(px(16.))
                .border_t_1()
                .border_color(theme.border)
                .child(
                    Button::new("onboarding-skip", "Skip")
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
                )
                .child(dots)
                .child(
                    h_flex()
                        .gap(px(8.))
                        .when(step > 0, |el| {
                            el.child(Button::new("onboarding-back", "Back").secondary().on_click(
                                cx.listener(|this, _, _, cx| this.go(back(this.step), cx)),
                            ))
                        })
                        .child(
                            Button::new("onboarding-next", primary_label(step))
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| match next(this.step) {
                                    Some(step) => this.go(step, cx),
                                    None => this.finish(cx),
                                })),
                        ),
                );

        div()
            .id("onboarding")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.finish(cx);
                }
            }))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., if theme.dark { 0.6 } else { 0.4 }))
            .occlude()
            .child(
                // 94 % by 92 % of the window, like the previous client's sheet.
                v_flex()
                    .w(relative(0.94))
                    .h(relative(0.92))
                    .overflow_hidden()
                    .rounded(radius::CARD)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .shadow_lg()
                    .child(
                        v_flex()
                            .id("onboarding-body")
                            .overflow_y_scroll()
                            .min_h(px(260.))
                            .pt(px(24.))
                            .px(px(24.))
                            .pb(px(16.))
                            .child(content),
                    )
                    .child(footer),
            )
            .into_any_element()
    }
}

fn step_body(step: &Step, theme: &Theme) -> AnyElement {
    let soft = theme.foreground.opacity(0.75);
    let panel = |el: gpui::Div| {
        el.overflow_hidden()
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_variant.opacity(0.7))
    };
    let (title_size, title_line) = if step.large_title {
        (20., 26.)
    } else {
        (16., 22.)
    };
    v_flex()
        .gap(px(12.))
        .child(
            div()
                .text_size(px(title_size))
                .line_height(px(title_line))
                .font_weight(FontWeight::SEMIBOLD)
                .child(step.title),
        )
        .children(step.intro.map(|intro| small_text(intro, soft)))
        .when(!step.bullets.is_empty(), |el| {
            el.child(
                panel(v_flex()).children(step.bullets.iter().enumerate().map(
                    |(index, (title, line))| {
                        h_flex()
                            .items_start()
                            .gap(px(12.))
                            .py(px(12.))
                            .px(px(16.))
                            .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                            .child(
                                div()
                                    .size(px(28.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(theme.primary_container)
                                    .text_color(theme.primary_on_container)
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(SharedString::from((index + 1).to_string())),
                            )
                            .child(
                                v_flex()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(*title),
                                    )
                                    .child(small_text(line, soft)),
                            )
                    },
                )),
            )
        })
        .children(
            step.notice
                .map(|notice| panel(div().py(px(12.)).px(px(16.))).child(small_text(notice, soft))),
        )
        .children(step.profile_button.map(|label| {
            h_flex().child(Button::new("onboarding-profile", label).soft().on_click(
                |_, window, cx| window.dispatch_action(Box::new(OpenProfileSettings), cx),
            ))
        }))
        .into_any_element()
}

fn small_text(text: &'static str, color: gpui::Hsla) -> gpui::Div {
    div()
        .text_size(px(13.))
        .line_height(px(18.))
        .text_color(color)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_go_forward_back_and_finish_on_the_last() {
        assert_eq!(next(0), Some(1));
        assert_eq!(next(2), Some(3));
        assert_eq!(next(LAST_STEP), None);
        assert_eq!(back(0), 0);
        assert_eq!(back(3), 2);
        assert_eq!(primary_label(0), "Next");
        assert_eq!(primary_label(LAST_STEP), "Finish");
    }

    #[test]
    fn shows_only_once_read_and_until_done() {
        assert!(!shows_guide(None));
        assert!(shows_guide(Some(&Onboarding::default())));
        let done = Onboarding {
            done: true,
            ..Onboarding::default()
        };
        assert!(!shows_guide(Some(&done)));
    }

    #[test]
    fn the_steps_of_the_previous_client_without_cinny() {
        let titles: Vec<_> = STEPS.iter().map(|step| step.title).collect();
        assert_eq!(
            titles,
            [
                "Welcome to Diddy",
                "Join a Diddy server",
                "Make it yours",
                "Calls & sound"
            ]
        );
        for step in &STEPS {
            let text = format!("{step:?}");
            assert!(!text.contains("Cinny"), "{}", step.title);
        }
    }
}
