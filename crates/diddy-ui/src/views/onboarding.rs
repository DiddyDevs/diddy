use web_time::{Duration, Instant};

use diddy_core::diddy_rooms::{DiddyRoom, SCAN_INTERVAL_SECS};
use diddy_core::{
    CoreEvent, Onboarding, Presence, ProfileStatus, ProfileUpdate, SessionState, UserProfile,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, SharedString, Window, div,
    hsla, px, relative,
};

use super::intro::IntroOpen;
use super::security::SecurityCenter;
use super::settings::OpenProfileSettings;
use super::styled_name::styled_name;
use crate::components::{Button, STATUS_OPTIONS, Spinner, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::name_style_model::resolve_name_style;
use crate::onboarding_profile_model::{
    NAME_COLORS, NAME_FONTS, StyleEdit, edited, picked_color, picked_font, save_message,
    shows_editor,
};
use crate::startup_dialogs_model::{GuideBlockers, STATE_GRACE, sheet_width, verification_unknown};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, fs, radius};
use diddy_i18n::{t, t_mark};

/// Whether the guide is open, or may still open for the account that was just signed in.
pub(crate) struct GuideAhead(pub bool);

impl gpui::Global for GuideAhead {}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub icon: Icon,
    pub title: &'static str,
    pub intro: Option<&'static str>,
    /// Numbered rows: a short title and a line under it.
    /// A title and a line each, with the sign a phone puts beside them.
    pub bullets: &'static [(Icon, &'static str, &'static str)],
    /// A framed note instead of a list.
    pub notice: Option<&'static str>,
    /// The step opens the profile settings with this label.
    pub profile_button: Option<&'static str>,
}

pub(crate) const STEPS: [Step; 4] = [
    Step {
        icon: Icon::Sun,
        title: t_mark!("Choose a theme"),
        intro: Some(t_mark!(
            "Select a look to apply it now. Find more in Settings → Appearance."
        )),
        bullets: &[],
        notice: None,
        profile_button: None,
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
        notice: None,
        profile_button: None,
    },
    Step {
        icon: Icon::Smile,
        title: t_mark!("Your profile"),
        intro: Some(t_mark!(
            "Choose a display name and avatar for your Matrix account."
        )),
        bullets: &[],
        notice: Some(t_mark!(
            "Name styles and badges are optional. Other Diddy users can see them in spaces with a Diddy Options room."
        )),
        profile_button: Some(t_mark!("Open Profile settings")),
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
        notice: None,
        profile_button: None,
    },
];

const SHEET_MAX_WIDTH: f32 = 560.;

/// The body is at least as high as the tallest plain step, so the buttons
/// stay where they are from one step to the next.
const BODY_MIN_HEIGHT: f32 = 360.;

pub(crate) const LAST_STEP: usize = STEPS.len() - 1;

const THEME: usize = 0;

/// When available, list the spaces that share Diddy profiles.
pub(crate) const SPACES: usize = 1;

/// The profile editor or a link to the regular Matrix profile.
pub(crate) const PROFILE: usize = 2;

/// The step after Back.
pub(crate) fn back(step: usize) -> usize {
    step.saturating_sub(1)
}

/// The step after Next; `None` on the last one, where the button finishes.
pub(crate) fn next(step: usize) -> Option<usize> {
    (step < LAST_STEP).then_some(step + 1)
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
pub(crate) fn guide_key(key: &str, step: usize, on_control: bool) -> Option<GuideKey> {
    match key {
        "escape" => Some(GuideKey::Close),
        "enter" if on_control => None,
        "enter" => Some(next(step).map_or(GuideKey::Finish, GuideKey::Go)),
        "right" => next(step).map(GuideKey::Go),
        "left" => (step > 0).then(|| GuideKey::Go(back(step))),
        _ => None,
    }
}

/// The main button's label.
pub(crate) fn primary_label(step: usize) -> &'static str {
    if step < LAST_STEP {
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

pub(crate) const JOIN_TEXT: &str = t_mark!(
    "Diddy automatically joins the Diddy Options rooms in these spaces to show shared profiles and badges. If you leave one, Diddy won’t rejoin it."
);

/// The word at the end of a room's row. Diddy uses a Diddy room as soon as
/// it is joined, so joined is connected.
pub(crate) fn room_status(room: &DiddyRoom) -> &'static str {
    if room.joined {
        t!("Connected")
    } else {
        t!("Not joined")
    }
}

/// Options rooms in different spaces often share the same name.
fn mark_joined(found: &mut [DiddyRoom], room_id: &str) {
    if let Some(room) = found.iter_mut().find(|room| room.room_id == room_id) {
        room.joined = true;
    }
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
    focus: FocusHandle,
    /// The Diddy rooms of the last look.
    found: Vec<DiddyRoom>,
    /// The joined spaces at the last look; a change looks again.
    space_ids: Vec<String>,
    scanning: bool,
    /// A space changed or a join completed during the scan.
    rescan: bool,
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
            this.sync_account(window, cx)
        })
        .detach();
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
            if let CoreEvent::OptionsRoomJoined { room_id, .. } = event {
                this.joined(room_id, cx);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(SCAN_INTERVAL_SECS))
                    .await;
                let Ok(()) = this.update(cx, |this, cx| this.scan(cx)) else {
                    break;
                };
            }
        })
        .detach();
        let mut guide = Self {
            state,
            security,
            ready_at: None,
            user_id: None,
            onboarding: None,
            step: 0,
            focus: cx.focus_handle(),
            found: Vec::new(),
            space_ids: Vec::new(),
            scanning: false,
            rescan: false,
            mine: None,
            loading_mine: false,
            saving: false,
            saved: None,
            closed_for_session: false,
        };
        guide.sync_account(window, cx);
        guide
    }

    /// Looks for Diddy rooms in the joined spaces, for the guide to show: it
    /// asks the server, so not for a guide that is done or closed.
    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.user_id.is_none()
            || !guide_visible(self.onboarding.as_ref(), self.closed_for_session)
        {
            return;
        }
        if self.scanning {
            self.rescan = true;
            return;
        }
        self.scanning = true;
        let user_id = self.user_id.clone();
        let find = self.state.read(cx).core().find_diddy_rooms();
        cx.spawn(async move |this, cx| {
            let found = find.await;
            this.update(cx, |this, cx| {
                this.scanning = false;
                if std::mem::take(&mut this.rescan) {
                    this.scan(cx);
                    return;
                }
                if this.user_id != user_id {
                    return;
                }
                match found {
                    Ok(found) => {
                        this.found = found;
                        cx.notify();
                    }
                    Err(err) => tracing::warn!("looking for Diddy rooms failed: {err:#}"),
                }
            })
            .ok();
        })
        .detach();
    }

    fn joined(&mut self, room_id: &str, cx: &mut Context<Self>) {
        // Never let an earlier membership check undo a successful join.
        self.rescan |= self.scanning;
        mark_joined(&mut self.found, room_id);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(onboarding) = self.onboarding.clone() else {
            return;
        };
        let save = self.state.read(cx).core().save_onboarding(onboarding);
        crate::spawn_request(cx, async move {
            if let Err(err) = save.await {
                tracing::warn!("saving the onboarding state failed: {err:#}");
            }
        })
        .detach();
        cx.notify();
    }

    fn sync_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (user_id, space_ids) = {
            let state = self.state.read(cx);
            let user_id = match &state.session {
                SessionState::LoggedIn { user_id, .. } => Some(user_id.clone()),
                _ => None,
            };
            let space_ids: Vec<String> =
                state.spaces.iter().map(|space| space.id.clone()).collect();
            (user_id, space_ids)
        };
        if user_id == self.user_id {
            // The first sync brings the spaces; joining or leaving one changes them.
            if space_ids != self.space_ids {
                self.space_ids = space_ids;
                self.scan(cx);
            }
            return;
        }
        self.user_id = user_id.clone();
        self.onboarding = None;
        self.ready_at = None;
        self.step = 0;
        self.found.clear();
        self.space_ids = space_ids;
        self.mine = None;
        self.saved = None;
        self.closed_for_session = false;
        cx.set_global(GuideAhead(user_id.is_some()));
        cx.notify();
        if user_id.is_none() {
            return;
        }
        let read = self.state.read(cx).core().onboarding();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(onboarding) = read.await else {
                cx.update(|_, cx| cx.set_global(GuideAhead(false))).ok();
                return;
            };
            this.update_in(cx, |this, _, cx| {
                if this.user_id != user_id {
                    return;
                }
                let show = shows_guide(Some(&onboarding));
                cx.set_global(GuideAhead(show));
                this.onboarding = Some(onboarding);
                this.scan(cx);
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
        self.save(cx);
    }

    fn go(&mut self, step: usize, cx: &mut Context<Self>) {
        self.step = step.min(LAST_STEP);
        // Sync may have brought more rooms since the last look.
        if self.step == SPACES {
            self.scan(cx);
        }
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
        mine.diddy = Some(diddy.clone());
        let update = ProfileUpdate {
            display_name: None,
            avatar: None,
            banner: None,
            banner_pos: None,
            diddy: Some(diddy),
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

    /// With a Diddy room: name font, name colour and status,
    /// each saved as soon as it is picked.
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
                t!(
                    "Pick a font and color for your name. You can change both later in \
                 Settings > Profile."
                ),
                theme,
            ))
            .child(field(t!("Name font"), fonts))
            .child(field(t!("Name color"), colors))
            .child(field(t!("Status"), statuses))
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
        } else if step == SPACES && !self.found.is_empty() {
            let rooms = self.found.clone();
            self.join_panel(&rooms, &theme)
        } else if step == PROFILE && shows_editor(&self.found) {
            self.mini_editor(&theme, cx)
        } else {
            step_body(&STEPS[step], &theme)
        };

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

        let skip = Button::new("onboarding-skip", t!("Skip"))
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| this.finish(cx)));
        let back = (step > 0).then(|| {
            Button::new("onboarding-back", t!("Back"))
                .on_click(cx.listener(|this, _, _, cx| this.go(back(this.step), cx)))
        });
        let next = Button::new("onboarding-next", primary_label(step))
            .primary()
            .on_click(cx.listener(|this, _, _, cx| match next(this.step) {
                Some(step) => this.go(step, cx),
                None => this.finish(cx),
            }));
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
                match guide_key(key, this.step, on_control) {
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

    fn join_panel(&self, rooms: &[DiddyRoom], theme: &Theme) -> AnyElement {
        let soft = theme.foreground.opacity(0.75);
        let all_joined = rooms.iter().all(|room| room.joined);
        let phone = theme.cell.is_some();
        let framed = |el: gpui::Div| {
            if phone {
                el.rounded(px(16.)).bg(theme.foreground.opacity(0.06))
            } else {
                el.rounded(radius::ROW)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_variant.opacity(0.7))
            }
        };
        let list = framed(v_flex().overflow_hidden()).children(rooms.iter().enumerate().map(
            |(index, room)| {
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(44.))
                    .py(px(8.))
                    .px(px(16.))
                    .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(fs(13.))
                                    .child(SharedString::from(room.name.clone())),
                            )
                            .when(!room.space_name.is_empty(), |el| {
                                el.child(
                                    div().truncate().text_size(fs(12.)).text_color(soft).child(
                                        SharedString::from(t!(
                                            "in {{name}}",
                                            name = room.space_name
                                        )),
                                    ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(fs(12.))
                            .text_color(soft)
                            .child(room_status(room)),
                    )
            },
        ));
        v_flex()
            .gap(px(12.))
            .child(header(&STEPS[SPACES], diddy_i18n::text(JOIN_TEXT), theme))
            .child(list)
            .when(all_joined, |el| {
                el.child(
                    framed(div())
                        .py(px(12.))
                        .px(px(16.))
                        .text_size(fs(13.))
                        .child(t!(
                            "You can now see other Diddy users’ profiles in these spaces."
                        )),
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
        .children(step.notice.map(|notice| {
            div()
                .p(px(16.))
                .rounded(px(16.))
                .bg(theme.foreground.opacity(0.06))
                .child(small_text(diddy_i18n::text(notice), theme.muted_foreground))
        }))
        .children(step.profile_button.map(|label| {
            h_flex().justify_center().child(
                Button::new("onboarding-profile", diddy_i18n::text(label))
                    .soft()
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(OpenProfileSettings), cx)
                    }),
            )
        }))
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
        .children(step.notice.map(|notice| {
            panel(div().py(px(12.)).px(px(16.))).child(small_text(diddy_i18n::text(notice), soft))
        }))
        .children(step.profile_button.map(|label| {
            h_flex().justify_center().child(
                Button::new("onboarding-profile", diddy_i18n::text(label))
                    .soft()
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(OpenProfileSettings), cx)
                    }),
            )
        }))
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
    fn keys_step_through_the_guide() {
        assert_eq!(guide_key("enter", 0, false), Some(GuideKey::Go(1)));
        assert_eq!(guide_key("enter", LAST_STEP, false), Some(GuideKey::Finish));
        assert_eq!(guide_key("enter", 0, true), None);
        assert_eq!(guide_key("right", LAST_STEP, false), None);
        assert_eq!(guide_key("left", 0, false), None);
        assert_eq!(guide_key("left", 2, true), Some(GuideKey::Go(1)));
        assert_eq!(guide_key("escape", 2, true), Some(GuideKey::Close));
        assert_eq!(guide_key("a", 2, false), None);
    }

    #[test]
    fn shows_only_once_read_and_until_done() {
        assert!(!shows_guide(None));
        assert!(shows_guide(Some(&Onboarding::default())));
        let done = Onboarding { done: true };
        assert!(!shows_guide(Some(&done)));
        assert!(guide_visible(Some(&Onboarding::default()), false));
        assert!(!guide_visible(Some(&Onboarding::default()), true));
        assert!(!guide_visible(Some(&done), false));
    }

    fn diddy_room(room_id: &str, space_id: &str, joined: bool) -> DiddyRoom {
        DiddyRoom {
            room_id: room_id.into(),
            name: "Diddy Options".into(),
            space_id: space_id.into(),
            space_name: "Friends".into(),
            joined,
            via: Vec::new(),
        }
    }

    #[test]
    fn auto_join_marks_only_the_matching_room() {
        let mut found = [
            diddy_room("!one:x", "!space1:x", false),
            diddy_room("!two:x", "!space2:x", false),
        ];
        mark_joined(&mut found, "!two:x");
        assert!(!found[0].joined && found[1].joined);
        mark_joined(&mut found, "!unknown:x");
        assert!(!found[0].joined);
    }

    #[test]
    fn the_room_list_explains_automatic_membership() {
        assert!(JOIN_TEXT.contains("Diddy Options"));
        // The text tells that Diddy joins by itself, and that leaving sticks.
        assert!(JOIN_TEXT.contains("automatically joins"));
        assert!(JOIN_TEXT.contains("won’t rejoin"));
        let rooms = [
            diddy_room("!a:x.org", "!s:x.org", true),
            diddy_room("!b:x.org", "!s:x.org", false),
        ];
        assert_eq!(room_status(&rooms[0]), "Connected");
        assert_eq!(room_status(&rooms[1]), "Not joined");
    }

    #[test]
    fn a_regular_account_gets_actions_without_a_diddy_room() {
        assert!(STEPS[THEME].intro.unwrap().contains("Appearance"));
        assert_eq!(
            STEPS[SPACES]
                .bullets
                .iter()
                .map(|(_, title, _)| *title)
                .collect::<Vec<_>>(),
            ["New Message", "Join with Address", "Create Room"]
        );
        assert!(STEPS[PROFILE].notice.unwrap().contains("optional"));
        assert!(STEPS[PROFILE].profile_button.is_some());
    }

    #[test]
    fn the_places_named_in_the_steps_exist() {
        assert_eq!(STEPS[PROFILE].title, "Your profile");
        // The calls tip names the settings page as the navigation does.
        let calls_tip = STEPS[LAST_STEP].bullets[0].2;
        let page = format!("Settings > {} ", Page::Calls.name());
        assert!(calls_tip.contains(&page), "{calls_tip}");
    }
}
