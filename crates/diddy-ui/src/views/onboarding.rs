//! The "Welcome to Diddy" guide a new account sees over Home, like the
//! previous client's `DiddyOnboarding`: four steps with Skip, Back,
//! Next/Finish and step dots. Finishing or skipping remember it per
//! account in `onboarding.json`, so it shows once; Escape only closes it
//! until the next start.
//!
//! The second step lists the Diddy rooms of the joined spaces. It only shows
//! their state: Diddy joins them by itself in the background (see
//! `options_rooms_upkeep`) and tells with a toast, and a room the user left
//! on purpose stays left. The list looks again every ten minutes and when the
//! joined spaces change.

use std::time::{Duration, Instant};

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
use crate::components::{Button, STATUS_OPTIONS, Spinner, h_flex, v_flex};
use crate::name_style_model::resolve_name_style;
use crate::onboarding_profile_model::{
    NAME_COLORS, NAME_FONTS, StyleEdit, edited, picked_color, picked_font, save_message,
    shows_editor,
};
use crate::startup_dialogs_model::{GuideBlockers, STATE_GRACE, sheet_width, verification_unknown};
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
                "Voice processing is made for speech. Settings > Calls & Audio explains how \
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

/// The widest the sheet gets: the previous client's sheet is `94vw` of a
/// window, which on a wide window made it a strip across the whole screen.
const SHEET_MAX_WIDTH: f32 = 560.;

/// The body is at least as high as the tallest plain step, so the buttons
/// stay where they are from one step to the next.
const BODY_MIN_HEIGHT: f32 = 340.;

pub(crate) const LAST_STEP: usize = STEPS.len() - 1;

/// "Make it yours", which has the small profile editor.
pub(crate) const MAKE_IT_YOURS: usize = 2;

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

/// Whether the guide is on screen: not done, and not closed with Escape in
/// this session (only Skip and Finish keep it away for good).
pub(crate) fn guide_visible(state: Option<&Onboarding>, closed_for_session: bool) -> bool {
    shows_guide(state) && !closed_for_session
}

/// The title of the room list on the guide's second step.
pub(crate) const JOIN_TITLE: &str = "Join a Diddy server";

pub(crate) const JOIN_TEXT: &str = "This server uses Diddy features. Diddy joins its Diddy room \
     by itself, to show profiles, name styles and badges of other Diddy users. A room you \
     left stays left.";

/// The word at the end of a room's row. Diddy uses a Diddy room as soon as
/// it is joined, so joined is connected.
pub(crate) fn room_status(room: &DiddyRoom) -> &'static str {
    if room.joined {
        "Connected"
    } else {
        "Not joined"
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
    /// The own profile for the "Make it yours" editor, once read.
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
        // The previous client looks again every ten minutes.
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

    /// Looks for Diddy rooms in the joined spaces.
    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.user_id.is_none() {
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
        cx.background_spawn(async move {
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
        cx.notify();
        if user_id.is_none() {
            return;
        }
        self.scan(cx);
        let read = self.state.read(cx).core().onboarding();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(onboarding) = read.await else { return };
            this.update_in(cx, |this, _, cx| {
                if this.user_id != user_id {
                    return;
                }
                let show = shows_guide(Some(&onboarding));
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
        self.save(cx);
    }

    fn go(&mut self, step: usize, cx: &mut Context<Self>) {
        self.step = step.min(LAST_STEP);
        if self.step == MAKE_IT_YOURS {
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

    /// "Make it yours" with a Diddy room: name font, name colour and status,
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
                        .text_size(px(12.))
                        .line_height(px(16.))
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
                let button = Button::new(("onboarding-font", index), *label).disabled(!ready);
                let button = if id == font {
                    button.primary()
                } else {
                    button.soft()
                };
                button.on_click(
                    cx.listener(move |this, _, _, cx| this.save_style(StyleEdit::Font(id), cx)),
                )
            }))
            .into_any_element();
        let ring = theme.foreground;
        let swatches = h_flex()
            .gap(px(8.))
            .children(NAME_COLORS.iter().enumerate().map(|(index, hex)| {
                let hex = *hex;
                let fill = gpui::Hsla::from(gpui::rgb(
                    u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0),
                ));
                let picked = color.as_deref() == Some(hex);
                div()
                    .id(("onboarding-color", index))
                    .size(px(24.))
                    .flex_none()
                    .rounded_full()
                    .border_2()
                    .border_color(if picked { ring } else { fill })
                    .bg(fill)
                    .when(ready, |el| {
                        el.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_style(StyleEdit::Color(hex), cx)
                            }))
                    })
            }));
        let style = resolve_name_style(stored.and_then(|d| d.name_style.as_ref()), theme);
        let colors = h_flex()
            .gap(px(16.))
            .child(swatches)
            .child(div().text_size(px(14.)).child(styled_name(
                "Your name",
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
                    Button::new(("onboarding-status", index), option.label).disabled(self.saving);
                let button = if choice == presence {
                    button.primary()
                } else {
                    button.soft()
                };
                button.on_click(cx.listener(move |this, _, _, cx| this.set_status(choice, cx)))
            }))
            .into_any_element();
        v_flex()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(STEPS[MAKE_IT_YOURS].title),
            )
            .child(small_text(
                "Pick a font and color for your name. Everything here can be changed later in \
                 Settings > Profile.",
                soft,
            ))
            .child(field("Name font", fonts))
            .child(field("Name color", colors))
            .child(field("Status", statuses))
            .when(self.mine.is_none() && self.loading_mine, |el| {
                el.child(h_flex().child(Spinner::new()))
            })
            .children(self.saved.clone().map(|message| {
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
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
        // Escape needs the focus, which the guide lost while something else
        // had the screen (verification, the settings).
        if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        let theme = cx.theme().clone();
        let step = self.step;
        // Step 2 lists the Diddy rooms that were found, like the previous client.
        let content = if step == 1 && !self.found.is_empty() {
            let rooms = self.found.clone();
            self.join_panel(&rooms, &theme)
        } else if step == MAKE_IT_YOURS && shows_editor(&self.found) {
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

        let footer =
            footer_row(&theme)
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
        div()
            .id("onboarding")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.escape(cx);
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
            .into_any_element()
    }

    /// The previous client's `JoinPanel`: the Diddy rooms with their state.
    /// Diddy joins them by itself, so there is nothing to press.
    fn join_panel(&self, rooms: &[DiddyRoom], theme: &Theme) -> AnyElement {
        let soft = theme.foreground.opacity(0.75);
        let all_joined = rooms.iter().all(|room| room.joined);
        let list = v_flex()
            .overflow_hidden()
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_variant.opacity(0.7))
            .children(rooms.iter().enumerate().map(|(index, room)| {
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
                                    .text_size(px(13.))
                                    .child(SharedString::from(room.name.clone())),
                            )
                            .when(!room.space_name.is_empty(), |el| {
                                el.child(
                                    div().truncate().text_size(px(12.)).text_color(soft).child(
                                        SharedString::from(format!("in {}", room.space_name)),
                                    ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(soft)
                            .child(room_status(room)),
                    )
            }));
        v_flex()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(JOIN_TITLE),
            )
            .child(small_text(JOIN_TEXT, soft))
            .child(list)
            .when(all_joined, |el| {
                el.child(
                    div()
                        .py(px(12.))
                        .px(px(16.))
                        .rounded(radius::ROW)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface_variant.opacity(0.7))
                        .text_size(px(13.))
                        .child("Connected: profiles of other Diddy users will show up"),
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
                                    // Wraps instead of running under the frame.
                                    .flex_1()
                                    .min_w_0()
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
    fn the_room_list_words_it_like_the_previous_client() {
        assert_eq!(JOIN_TITLE, "Join a Diddy server");
        assert!(JOIN_TEXT.starts_with("This server uses Diddy features."));
        // The text tells that Diddy joins by itself, and that leaving sticks.
        assert!(JOIN_TEXT.contains("joins its Diddy room by itself"));
        assert!(JOIN_TEXT.contains("stays left"));
        let rooms = [
            diddy_room("!a:x.org", "!s:x.org", true),
            diddy_room("!b:x.org", "!s:x.org", false),
        ];
        assert_eq!(room_status(&rooms[0]), "Connected");
        assert_eq!(room_status(&rooms[1]), "Not joined");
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
        assert_eq!(STEPS[MAKE_IT_YOURS].title, "Make it yours");
        // The calls tip names the settings page as the navigation does.
        let calls_tip = STEPS[LAST_STEP].bullets[0].1;
        let page = format!("Settings > {} ", Page::Calls.name());
        assert!(calls_tip.contains(&page), "{calls_tip}");
        for step in &STEPS {
            let text = format!("{step:?}");
            assert!(!text.contains("Cinny"), "{}", step.title);
        }
    }
}
