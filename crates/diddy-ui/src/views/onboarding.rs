use web_time::Instant;

use diddy_core::{Onboarding, Presence, ProfileStatus, ProfileUpdate, SessionState, UserProfile};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, SharedString, Window, div,
    hsla, px, relative,
};

use super::intro::IntroOpen;
use super::security::SecurityCenter;
use super::styled_name::styled_name;
use crate::components::{Button, STATUS_OPTIONS, Spinner, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::name_style_model::resolve_name_style;
use crate::onboarding_profile_model::{
    NAME_COLORS, NAME_FONTS, StyleEdit, edited, picked_color, picked_font, save_message,
};
use crate::startup_dialogs_model::{GuideBlockers, STATE_GRACE, sheet_width, verification_unknown};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, fs, radius};
use crate::verification_prompt_model::{RecoveryOffer, recovery_missing, recovery_offer};
use diddy_i18n::{t, t_mark};

/// Whether the guide is open, or may still open for the account that was just signed in.
pub(crate) struct GuideAhead(pub bool);

impl gpui::Global for GuideAhead {}

/// The account whose home reminder is still allowed, from the guide's file read.
pub(super) struct RecoveryReminder(pub Option<String>);

impl gpui::Global for RecoveryReminder {}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub icon: Icon,
    pub title: &'static str,
    pub intro: Option<&'static str>,
    /// A title and a line each, with the sign a phone puts beside them.
    pub bullets: &'static [(Icon, &'static str, &'static str)],
}

/// The last one is only there for an account without a recovery key, see
/// [`step_count`].
pub(crate) const STEPS: [Step; 5] = [
    Step {
        icon: Icon::Sun,
        title: t_mark!("Choose a theme"),
        intro: Some(t_mark!(
            "Select a look to apply it now. Find more in Settings → Appearance."
        )),
        bullets: &[],
    },
    Step {
        icon: Icon::Space,
        title: t_mark!("Your spaces"),
        intro: Some(t_mark!(
            "Your Matrix account is all you need to get started."
        )),
        bullets: &[
            (
                Icon::Message,
                t_mark!("New Message"),
                t_mark!("Find a friend by their full Matrix ID, like @alex:example.org."),
            ),
            (
                Icon::Link,
                t_mark!("Join with Address"),
                t_mark!("Paste a room address to join a conversation."),
            ),
            (
                Icon::Plus,
                t_mark!("Create Room"),
                t_mark!("Give your group a room of its own and invite friends."),
            ),
        ],
    },
    Step {
        icon: Icon::Smile,
        title: t_mark!("Your profile"),
        intro: Some(t_mark!(
            "Pick a font and color for your name. You can change both later in \
             Settings > Profile."
        )),
        bullets: &[],
    },
    Step {
        icon: Icon::Headphone,
        title: t_mark!("Calls & sound"),
        intro: None,
        bullets: &[
            (
                Icon::Headphone,
                t_mark!("Music sounds glitchy?"),
                t_mark!(
                    "Voice processing is made for speech. Settings > Calls & Audio explains how \
                 to turn it off for music."
                ),
            ),
            (
                Icon::Setting,
                t_mark!("Pick your devices"),
                t_mark!(
                    "Next to the microphone and headphones buttons in a call you can choose the \
                 device."
                ),
            ),
            (
                Icon::VolumeHigh,
                t_mark!("Soundboard"),
                t_mark!("Open the soundboard in a call to play short sounds for everyone."),
            ),
        ],
    },
    Step {
        icon: Icon::ShieldLock,
        title: t_mark!("Keep your messages"),
        intro: Some(t_mark!(
            "Your messages are encrypted. If you lose this device, only a recovery key can \
             bring them back."
        )),
        bullets: &[],
    },
];

const SHEET_MAX_WIDTH: f32 = 560.;

/// The body is at least as high as the tallest plain step, so the buttons
/// stay where they are from one step to the next.
const BODY_MIN_HEIGHT: f32 = 360.;

const THEME: usize = 0;

/// The small profile editor.
pub(crate) const PROFILE: usize = 2;

/// The step about the recovery key.
const RECOVERY: usize = STEPS.len() - 1;

/// How many steps the guide has, with the one about the recovery key or not.
pub(crate) fn step_count(recovery_step: bool) -> usize {
    if recovery_step { STEPS.len() } else { RECOVERY }
}

/// The step after Back.
pub(crate) fn back(step: usize) -> usize {
    step.saturating_sub(1)
}

/// The step after Next; `None` on the last of `count`, where the button
/// finishes.
pub(crate) fn next(step: usize, count: usize) -> Option<usize> {
    (step + 1 < count).then_some(step + 1)
}

/// What a key does in the guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuideKey {
    Close,
    Go(usize),
    Finish,
}

/// Escape closes, the arrows and Enter step through. Enter on a control the
/// user walked to with Tab presses that control instead.
pub(crate) fn guide_key(
    key: &str,
    step: usize,
    count: usize,
    on_control: bool,
) -> Option<GuideKey> {
    match key {
        "escape" => Some(GuideKey::Close),
        "enter" if on_control => None,
        "enter" => Some(next(step, count).map_or(GuideKey::Finish, GuideKey::Go)),
        "right" => next(step, count).map(GuideKey::Go),
        "left" => (step > 0).then(|| GuideKey::Go(back(step))),
        _ => None,
    }
}

/// The main button's label.
pub(crate) fn primary_label(step: usize, count: usize) -> &'static str {
    if next(step, count).is_some() {
        t!("Next")
    } else {
        t!("Finish")
    }
}

/// The guide shows once the account's state is read, until it is done.
pub(crate) fn shows_guide(state: Option<&Onboarding>) -> bool {
    state.is_some_and(|state| !state.done)
}

/// Whether the guide is on screen: not done, and not closed with Escape in
/// this session (only Skip and Finish keep it away for good).
pub(crate) fn guide_visible(state: Option<&Onboarding>, closed_for_session: bool) -> bool {
    shows_guide(state) && !closed_for_session
}

pub struct OnboardingGuide {
    state: Entity<AppState>,
    /// Verification comes first: the guide waits while it has the screen.
    security: Entity<SecurityCenter>,
    /// When the account's state was read, for the short wait for the
    /// verification state of a new session.
    ready_at: Option<Instant>,
    /// The account the guide was read for, so that switching accounts reads
    /// the other account's file.
    user_id: Option<String>,
    /// `None` until read; the guide stays hidden meanwhile.
    onboarding: Option<Onboarding>,
    step: usize,
    /// The account lacked a recovery key at some point while this guide was
    /// there. The step stays then, or it would vanish under the person who has
    /// just made one.
    recovery_step: bool,
    focus: FocusHandle,
    /// The signed-in user’s profile, once loaded for editing.
    mine: Option<UserProfile>,
    loading_mine: bool,
    /// The editor is saving a change.
    saving: bool,
    /// "Saved." or why saving failed, under the editor.
    saved: Option<String>,
    /// Escape closed the guide until the next start or account switch.
    closed_for_session: bool,
}

impl OnboardingGuide {
    pub fn new(
        security: Entity<SecurityCenter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe(&security, |_, _, cx| cx.notify()).detach();
        cx.observe_in(&state, window, |this, _, window, cx| {
            this.sync_account(window, cx);
            this.note_recovery(cx);
        })
        .detach();
        let mut guide = Self {
            state,
            security,
            ready_at: None,
            user_id: None,
            onboarding: None,
            step: 0,
            recovery_step: false,
            focus: cx.focus_handle(),
            mine: None,
            loading_mine: false,
            saving: false,
            saved: None,
            closed_for_session: false,
        };
        guide.sync_account(window, cx);
        guide.note_recovery(cx);
        guide
    }

    /// Adds the step about the recovery key once the account turns out to lack
    /// one. It is the last, so a late arrival moves nothing.
    fn note_recovery(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if !self.recovery_step
            && self.user_id.is_some()
            && recovery_missing(&state.encryption, state.session_expired)
        {
            self.recovery_step = true;
            cx.notify();
        }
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
        self.ready_at = None;
        self.step = 0;
        self.recovery_step = false;
        self.mine = None;
        self.saved = None;
        self.closed_for_session = false;
        cx.set_global(RecoveryReminder(None));
        cx.set_global(GuideAhead(user_id.is_some()));
        cx.notify();
        let Some(owner) = user_id else { return };
        let read = self.state.read(cx).core().onboarding();
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, _, cx| {
                if this.user_id.as_ref() != Some(&owner) {
                    return;
                }
                let Ok(onboarding) = result else {
                    cx.set_global(GuideAhead(false));
                    return;
                };
                if !onboarding.recovery_dismissed(&owner) {
                    cx.set_global(RecoveryReminder(Some(owner)));
                }
                let show = shows_guide(Some(&onboarding));
                cx.set_global(GuideAhead(show));
                this.onboarding = Some(onboarding);
                if show {
                    this.ready_at = Some(Instant::now());
                    // The wait for the verification state ends by itself.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(STATE_GRACE).await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .detach();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Skip and Finish: the guide does not come back by itself.
    fn finish(&mut self, cx: &mut Context<Self>) {
        let Some(onboarding) = self.onboarding.as_mut() else {
            return;
        };
        onboarding.finish();
        cx.set_global(GuideAhead(false));
        let save = self
            .state
            .read(cx)
            .core()
            .edit_onboarding(Onboarding::finish);
        crate::spawn_request(cx, async move {
            if let Err(err) = save.await {
                tracing::warn!("saving the onboarding state failed: {err:#}");
            }
        })
        .detach();
        cx.notify();
    }

    fn go(&mut self, step: usize, cx: &mut Context<Self>) {
        self.step = step.min(step_count(self.recovery_step) - 1);
        if self.step == PROFILE {
            self.load_mine(cx);
        }
        cx.notify();
    }

    /// Reads the own profile for the editor, once.
    fn load_mine(&mut self, cx: &mut Context<Self>) {
        if self.mine.is_some() || self.loading_mine || self.user_id.is_none() {
            return;
        }
        self.loading_mine = true;
        let user_id = self.user_id.clone();
        let load = self.state.read(cx).core().load_own_profile();
        cx.spawn(async move |this, cx| {
            let profile = load.await;
            this.update(cx, |this, cx| {
                this.loading_mine = false;
                if this.user_id != user_id {
                    return;
                }
                match profile {
                    Ok(profile) => this.mine = Some(profile),
                    Err(err) => {
                        tracing::warn!("reading the own profile failed: {err:#}");
                        this.saved = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Saves a new name font or colour, keeping the rest of the profile.
    fn save_style(&mut self, edit: StyleEdit, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let presence = self.state.read(cx).own_presence.presence;
        let Some(mine) = self.mine.as_mut() else {
            return;
        };
        let Some(mut diddy) = edited(mine.diddy.as_ref(), edit) else {
            return;
        };
        // As in Settings > Profile: the status may have changed since.
        diddy.status = Some(ProfileStatus::from_presence(presence));
        let before = mine.diddy.replace(diddy.clone());
        let update = ProfileUpdate {
            display_name: None,
            avatar: None,
            banner: None,
            banner_pos: None,
            diddy: Some(diddy),
            diddy_before: Some(before.unwrap_or_default()),
        };
        let request = self.state.read(cx).core().update_own_profile(update);
        self.saving = true;
        self.saved = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                this.saved = Some(match &result {
                    Ok(_) => save_message(Ok(())),
                    Err(err) => save_message(Err(&format!("{err:#}"))),
                });
                if result.is_err() {
                    // Part of the change may have gone through.
                    this.mine = None;
                    this.load_mine(cx);
                }
                // The own name elsewhere in the app shows the new style.
                if let Some(own) = this.user_id.clone() {
                    this.state
                        .update(cx, |state, cx| state.request_profile(own, true, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sets the status, like the status menu.
    fn set_status(&mut self, presence: Presence, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let state = self.state.read(cx);
        let message = state.own_presence.status_message.clone();
        let request = state.core().set_presence(presence, message);
        self.saving = true;
        self.saved = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                this.saved = Some(match &result {
                    Ok(()) => save_message(Ok(())),
                    Err(err) => save_message(Err(&format!("{err:#}"))),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The step about the recovery key, with its button or what became of it.
    fn recovery_body(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let offer = recovery_offer(&state.encryption, state.session_expired);
        let below = match offer {
            RecoveryOffer::Create => {
                let button = Button::new("onboarding-recovery", t!("Create a recovery key"))
                    .soft()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.security
                            .update(cx, |security, cx| security.open_setup_recovery(window, cx))
                    }));
                Some(h_flex().justify_center().child(button))
            }
            RecoveryOffer::AlreadySetUp => Some(
                h_flex()
                    .justify_center()
                    .gap(px(8.))
                    .child(icon(Icon::Check, px(16.)).color(theme.success))
                    .child(small_text(
                        t!("Your recovery key is set up."),
                        theme.foreground,
                    )),
            ),
            RecoveryOffer::Nothing => None,
        };
        v_flex()
            .gap(px(16.))
            .child(step_body(&STEPS[RECOVERY], theme))
            .children(below)
            .into_any_element()
    }

    /// Name font, name colour and status, each saved as soon as it is picked.
    fn mini_editor(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let soft = theme.foreground.opacity(0.75);
        let stored = self.mine.as_ref().and_then(|mine| mine.diddy.as_ref());
        let ready = self.mine.is_some() && !self.saving;
        let font = picked_font(stored).to_owned();
        let color = picked_color(stored);
        let presence = self.state.read(cx).own_presence.presence;
        let field = |label: &'static str, control: AnyElement| {
            v_flex()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(fs(12.))
                        .line_height(fs(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(control)
        };
        let fonts = h_flex()
            .flex_wrap()
            .gap(px(6.))
            .children(NAME_FONTS.iter().enumerate().map(|(index, (id, label))| {
                let id = *id;
                let button = Button::new(("onboarding-font", index), diddy_i18n::text(label))
                    .disabled(!ready);
                let button = if id == font {
                    button.soft()
                } else {
                    button.secondary()
                };
                button.on_click(
                    cx.listener(move |this, _, _, cx| this.save_style(StyleEdit::Font(id), cx)),
                )
            }))
            .into_any_element();
        let ring = theme.foreground;
        let swatches = h_flex()
            // The name in its colour goes under them where it does not fit beside.
            .flex_wrap()
            .gap(px(8.))
            .children(NAME_COLORS.iter().enumerate().map(|(index, hex)| {
                let hex = *hex;
                let fill = gpui::Hsla::from(gpui::rgb(
                    u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0),
                ));
                let picked = color.as_deref() == Some(hex);
                div()
                    .id(("onboarding-color", index))
                    .size(px(28.))
                    .flex_none()
                    .rounded_full()
                    .border_2()
                    .border_color(if picked { ring } else { fill })
                    .bg(fill)
                    .when(ready, |el| {
                        focus::control(el, theme)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_style(StyleEdit::Color(hex), cx)
                            }))
                    })
            }));
        let style = resolve_name_style(stored.and_then(|d| d.name_style.as_ref()), theme);
        let colors = h_flex()
            .gap(px(16.))
            .child(swatches)
            .child(div().text_size(fs(14.)).child(styled_name(
                t!("Your name"),
                &style,
                Some(theme.foreground),
            )))
            .into_any_element();
        let statuses = h_flex()
            .flex_wrap()
            .gap(px(6.))
            .children(STATUS_OPTIONS.iter().enumerate().map(|(index, option)| {
                let choice = option.presence;
                let button =
                    Button::new(("onboarding-status", index), diddy_i18n::text(option.label))
                        .disabled(self.saving);
                let button = if choice == presence {
                    button.soft()
                } else {
                    button.secondary()
                };
                button.on_click(cx.listener(move |this, _, _, cx| this.set_status(choice, cx)))
            }))
            .into_any_element();
        v_flex()
            .gap(px(12.))
            .child(header(
                &STEPS[PROFILE],
                diddy_i18n::text(STEPS[PROFILE].intro.unwrap_or_default()),
                theme,
            ))
            .child(field(t!("Name font"), fonts))
            .child(field(t!("Name color"), colors))
            .child(field(t!("Status"), statuses))
            .child(small_text(
                t!(
                    "Everyone who uses Diddy can see these. You can change that in \
                     Settings > Privacy."
                ),
                soft,
            ))
            .when(self.mine.is_none() && self.loading_mine, |el| {
                el.child(h_flex().child(Spinner::new()))
            })
            .children(self.saved.clone().map(|message| {
                div()
                    .text_size(fs(12.))
                    .line_height(fs(16.))
                    .text_color(soft)
                    .child(message)
            }))
            .into_any_element()
    }
}

impl Render for OnboardingGuide {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.may_show(cx) {
            return div().into_any_element();
        }
        // Keys need the focus, which the guide lost while something else
        // had the screen (verification, the settings).
        if !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        let theme = cx.theme().clone();
        let step = self.step;
        let count = step_count(self.recovery_step);
        let content = if step == THEME {
            let first = &STEPS[THEME];
            v_flex()
                .gap(px(16.))
                .child(header(
                    first,
                    diddy_i18n::text(first.intro.unwrap_or_default()),
                    &theme,
                ))
                .child(super::settings::welcome_themes(window, cx))
                .into_any_element()
        } else if step == PROFILE {
            self.mini_editor(&theme, cx)
        } else if step == RECOVERY {
            self.recovery_body(&theme, cx)
        } else {
            step_body(&STEPS[step], &theme)
        };

        let dots = h_flex().gap(px(6.)).children((0..count).map(|index| {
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

        let skip = Button::new("onboarding-skip", t!("Skip"))
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| this.finish(cx)));
        let back = (step > 0).then(|| {
            Button::new("onboarding-back", t!("Back"))
                .on_click(cx.listener(|this, _, _, cx| this.go(back(this.step), cx)))
        });
        let next = Button::new("onboarding-next", primary_label(step, count))
            .primary()
            .on_click(
                cx.listener(move |this, _, _, cx| match next(this.step, count) {
                    Some(step) => this.go(step, cx),
                    None => this.finish(cx),
                }),
            );
        let footer = if theme.cell.is_some() {
            v_flex()
                .flex_none()
                .px(px(24.))
                .pb(px(8.))
                .gap(px(12.))
                .child(h_flex().justify_center().child(dots))
                .child(next.large())
                .child(
                    h_flex()
                        .justify_center()
                        .gap(px(8.))
                        .children(back.map(|back| back.ghost()))
                        .child(skip),
                )
        } else {
            let steps = h_flex()
                .gap(px(8.))
                .children(back.map(|back| back.secondary()))
                .child(next);
            footer_row(&theme).child(skip).child(dots).child(steps)
        };

        let width = px(sheet_width(
            f32::from(window.viewport_size().width),
            SHEET_MAX_WIDTH,
        ));
        self.frame(content, footer, width, &theme, cx)
    }
}

impl OnboardingGuide {
    /// Whether the guide is read, not done and has the screen to itself: the
    /// Matrix introduction and verification come first.
    fn may_show(&self, cx: &Context<Self>) -> bool {
        if !guide_visible(self.onboarding.as_ref(), self.closed_for_session) {
            return false;
        }
        let blockers = GuideBlockers {
            intro_open: cx.try_global::<IntroOpen>().is_some_and(|open| open.0),
            verification: self.security.read(cx).verification_pending(cx),
            verification_unknown: verification_unknown(&self.state.read(cx).encryption),
        };
        blockers.allows_guide(self.ready_at.map(|at| at.elapsed()).unwrap_or_default())
    }

    /// Escape: closes the guide for this session; it comes back at the next
    /// start until Skip or Finish.
    fn escape(&mut self, cx: &mut Context<Self>) {
        if shows_guide(self.onboarding.as_ref()) {
            self.closed_for_session = true;
            cx.set_global(GuideAhead(false));
            cx.notify();
        }
    }

    /// The sheet over the app, with the body above the footer.
    fn frame(
        &self,
        content: AnyElement,
        footer: gpui::Div,
        width: gpui::Pixels,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let phone = theme.cell.is_some();
        focus::trap(div().id("onboarding"), &self.focus)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let on_control = !this.focus.is_focused(window);
                let key = event.keystroke.key.as_str();
                let count = step_count(this.recovery_step);
                match guide_key(key, this.step, count, on_control) {
                    Some(GuideKey::Close) => this.escape(cx),
                    Some(GuideKey::Go(step)) => this.go(step, cx),
                    Some(GuideKey::Finish) => this.finish(cx),
                    None => return,
                }
                cx.stop_propagation();
            }))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .occlude()
            .map(|el| {
                if phone {
                    // The whole screen, with the buttons at its bottom.
                    let insets = super::phone::insets();
                    return el.bg(theme.window).child(
                        v_flex()
                            .size_full()
                            .pt(insets.top)
                            .pb(insets.bottom)
                            .text_color(theme.foreground)
                            .child(
                                v_flex()
                                    .id("onboarding-body")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p(px(24.))
                                    .child(content),
                            )
                            .child(footer),
                    );
                }
                el.items_center()
                    .justify_center()
                    .child(super::phone::dim(hsla(
                        0.,
                        0.,
                        0.,
                        if theme.dark { 0.6 } else { 0.4 },
                    )))
                    .child(
                        // As wide as [`sheet_width`] says, and only as tall as its
                        // content (at most 92 % of the window), so no blank area
                        // stays under the footer; a longer body scrolls.
                        v_flex()
                            .w(width)
                            .max_h(relative(0.92))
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
                                    .min_h(px(BODY_MIN_HEIGHT))
                                    .pt(px(24.))
                                    .px(px(24.))
                                    .pb(px(16.))
                                    .child(content),
                            )
                            .child(footer),
                    )
            })
            .into_any_element()
    }
}

/// The bar under the sheet's body.
fn footer_row(theme: &Theme) -> gpui::Div {
    h_flex()
        .justify_between()
        .items_center()
        .gap(px(12.))
        .pt(px(12.))
        .px(px(24.))
        .pb(px(16.))
        .border_t_1()
        .border_color(theme.border)
}

/// A step on a phone: what is new as the system introduces it, a sign beside each point.
fn phone_step_body(step: &Step, theme: &Theme) -> AnyElement {
    let points = step.bullets.iter().map(|&(glyph, title, line)| {
        h_flex()
            .items_start()
            .gap(px(16.))
            .child(
                h_flex()
                    .flex_none()
                    .size(px(36.))
                    .justify_center()
                    .child(icon(glyph, px(30.)).color(theme.primary)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(fs(16.))
                            .line_height(fs(21.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::text(title)),
                    )
                    .child(
                        div()
                            .text_size(fs(15.))
                            .line_height(fs(20.))
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::text(line)),
                    ),
            )
    });
    v_flex()
        .pt(px(32.))
        .gap(px(36.))
        .child(header(
            step,
            step.intro.map(diddy_i18n::text).unwrap_or_default(),
            theme,
        ))
        .when(!step.bullets.is_empty(), |el| {
            el.child(v_flex().gap(px(24.)).px(px(8.)).children(points))
        })
        .into_any_element()
}

fn step_body(step: &Step, theme: &Theme) -> AnyElement {
    if theme.cell.is_some() {
        return phone_step_body(step, theme);
    }
    let soft = theme.foreground.opacity(0.75);
    let panel = |el: gpui::Div| {
        el.overflow_hidden()
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_variant.opacity(0.7))
    };
    v_flex()
        .gap(px(12.))
        .child(header(
            step,
            step.intro.map(diddy_i18n::text).unwrap_or_default(),
            theme,
        ))
        .when(!step.bullets.is_empty(), |el| {
            el.child(
                panel(v_flex()).children(step.bullets.iter().enumerate().map(
                    |(index, (_, title, line))| {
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
                                    .text_size(fs(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(SharedString::from((index + 1).to_string())),
                            )
                            .child(
                                v_flex()
                                    // Wraps instead of running under the frame.
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(fs(12.))
                                            .line_height(fs(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(diddy_i18n::text(title)),
                                    )
                                    .child(small_text(diddy_i18n::text(line), soft)),
                            )
                    },
                )),
            )
        })
        .into_any_element()
}

/// A step's icon, title and one line about it.
fn header(step: &Step, intro: &'static str, theme: &Theme) -> gpui::Div {
    let phone = theme.cell.is_some();
    v_flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .size(px(56.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.primary_container)
                .child(icon(step.icon, px(28.)).color(theme.primary_on_container)),
        )
        .child(
            div()
                .text_size(fs(if phone { 30. } else { 20. }))
                .line_height(fs(if phone { 36. } else { 26. }))
                .text_center()
                .font_weight(if phone {
                    FontWeight::BOLD
                } else {
                    FontWeight::SEMIBOLD
                })
                .child(diddy_i18n::text(step.title)),
        )
        .when(!intro.is_empty(), |el| {
            el.child(
                small_text(intro, theme.foreground.opacity(0.75))
                    .w_full()
                    .text_center(),
            )
        })
}

fn small_text(text: &'static str, color: gpui::Hsla) -> gpui::Div {
    div()
        .text_size(fs(13.))
        .line_height(fs(18.))
        .text_color(color)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::settings::Page;

    const CALLS: usize = 3;

    #[test]
    fn steps_go_forward_back_and_finish_on_the_last() {
        let count = step_count(false);
        assert_eq!(count, 4);
        assert_eq!(next(0, count), Some(1));
        assert_eq!(next(2, count), Some(3));
        assert_eq!(next(CALLS, count), None);
        assert_eq!(back(0), 0);
        assert_eq!(back(3), 2);
        assert_eq!(primary_label(0, count), "Next");
        assert_eq!(primary_label(CALLS, count), "Finish");
    }

    #[test]
    fn a_missing_recovery_key_adds_a_last_step() {
        let count = step_count(true);
        assert_eq!(count, 5);
        assert_eq!(STEPS[RECOVERY].title, "Keep your messages");
        assert_eq!(next(CALLS, count), Some(RECOVERY));
        assert_eq!(primary_label(CALLS, count), "Next");
        assert_eq!(next(RECOVERY, count), None);
        assert_eq!(primary_label(RECOVERY, count), "Finish");
        assert_eq!(
            guide_key("enter", RECOVERY, count, false),
            Some(GuideKey::Finish)
        );
        assert_eq!(guide_key("right", RECOVERY, count, false), None);
        assert_eq!(
            guide_key("left", RECOVERY, count, false),
            Some(GuideKey::Go(CALLS))
        );
    }

    #[test]
    fn keys_step_through_the_guide() {
        let count = step_count(false);
        assert_eq!(guide_key("enter", 0, count, false), Some(GuideKey::Go(1)));
        assert_eq!(
            guide_key("enter", CALLS, count, false),
            Some(GuideKey::Finish)
        );
        assert_eq!(guide_key("enter", 0, count, true), None);
        assert_eq!(guide_key("right", CALLS, count, false), None);
        assert_eq!(guide_key("left", 0, count, false), None);
        assert_eq!(guide_key("left", 2, count, true), Some(GuideKey::Go(1)));
        assert_eq!(guide_key("escape", 2, count, true), Some(GuideKey::Close));
        assert_eq!(guide_key("a", 2, count, false), None);
    }

    #[test]
    fn shows_only_once_read_and_until_done() {
        assert!(!shows_guide(None));
        assert!(shows_guide(Some(&Onboarding::default())));
        let done = Onboarding {
            done: true,
            ..Default::default()
        };
        assert!(!shows_guide(Some(&done)));
        assert!(guide_visible(Some(&Onboarding::default()), false));
        assert!(!guide_visible(Some(&Onboarding::default()), true));
        assert!(!guide_visible(Some(&done), false));
    }

    #[test]
    fn a_regular_account_gets_actions() {
        assert!(STEPS[THEME].intro.unwrap().contains("Appearance"));
        assert_eq!(
            STEPS[1]
                .bullets
                .iter()
                .map(|(_, title, _)| *title)
                .collect::<Vec<_>>(),
            ["New Message", "Join with Address", "Create Room"]
        );
    }

    #[test]
    fn the_places_named_in_the_steps_exist() {
        assert_eq!(STEPS[PROFILE].title, "Your profile");
        // The calls tip names the settings page as the navigation does.
        let calls_tip = STEPS[CALLS].bullets[0].2;
        let page = format!("Settings > {} ", Page::Calls.name());
        assert!(calls_tip.contains(&page), "{calls_tip}");
    }
}
