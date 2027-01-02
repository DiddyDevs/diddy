use web_time::{Duration, Instant};

use diddy_core::companion::{CompanionPhase, CompanionView};
use diddy_core::settings::CallDeviceKind;
use diddy_core::{CallSessionView, MicProblem};
use diddy_plugins::call_view::ButtonPress;
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Bounds, Div, FontWeight, MouseButton, Pixels, Point, SharedString,
    Stateful, Window, canvas, div, point, px, relative,
};

use super::companion_dialog::{CompanionDialog, CompanionDialogClosed};
use super::devices::DeviceMenu;
use super::layout::{self, BarItem, BarLayout};
use super::panel::muted_hint;
use super::soundboard::{MENU_WIDTH, SoundboardMenu};
use super::widgets::{Tone, chevron, control_button, control_card, divider, popover, split};
use super::words::{key_name, with_key};
use super::{BarMenu, CallView, press_microphone, press_sound, run_command, set_camera};
use crate::call_state;
use crate::companion_model::{LineButton, bar_line, button_label};
use crate::components::{ContextMenu, Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::plugin_page;
use crate::plugin_page_model::plugin_icon;
use crate::state::on_phone;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::views::phone;

/// Between a button and the menu it opens.
const MENU_GAP: Pixels = px(8.);
/// A press outside a menu closes it before the button under the pointer hears
/// of the press; both happen within this time.
const SAME_PRESS: Duration = Duration::from_millis(50);

/// One line about the call, at most `width` wide on a phone.
fn toast_line(text: SharedString, warning: bool, width: f32, phone: bool, theme: &Theme) -> Div {
    h_flex()
        .max_w(px(if phone { width } else { 640. }))
        .min_w_0()
        .gap(px(8.))
        .min_h(fs(32.))
        .py(px(4.))
        .pl(px(12.))
        .pr(px(8.))
        .map(|el| {
            if phone {
                // Calm: no frame, no shadow, and lines as tight as a footnote's.
                return el
                    .w_full()
                    .rounded(px(16.))
                    .bg(theme.secondary)
                    .py(px(8.))
                    .text_size(px(13.))
                    .line_height(px(18.));
            }
            el.rounded(radius::CONTROL)
                .border_1()
                .border_color(theme.rim)
                .bg(theme.menu)
                .shadow(theme.shadow_1())
                .text_size(fs(font_size::CAPTION))
        })
        .child(
            icon(if warning { Icon::Warning } else { Icon::Info }, px(16.)).color(if warning {
                theme.warning
            } else {
                theme.muted_foreground
            }),
        )
        .child(div().min_w_0().pr(px(4.)).child(text))
}

/// What one can press at the end of such a line.
fn toast_action(id: &'static str, label: SharedString, theme: &Theme) -> Stateful<Div> {
    let hover = theme.list_hover;
    focus::control(
        div()
            .id(id)
            .flex_none()
            .px(px(8.))
            .py(px(4.))
            .rounded(radius::SMALL)
            .text_color(theme.primary)
            .font_weight(FontWeight::SEMIBOLD),
        theme,
    )
    .cursor_pointer()
    .hover(move |el| el.bg(hover))
    .child(label)
}

impl CallView {
    /// Makes `button` open `menu` next to itself, or close it.
    pub(super) fn opens(
        &self,
        button: Stateful<Div>,
        menu: BarMenu,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (places, placed) = (self.menu_places.clone(), menu.clone());
        let pressed = menu.clone();
        button
            .child(
                canvas(
                    move |bounds, _, _| {
                        let mut places = places.borrow_mut();
                        places.retain(|(menu, _)| *menu != placed);
                        places.push((placed, bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| {
                    this.press_closed_menu = this
                        .dismissed
                        .take()
                        .is_some_and(|(menu, at)| menu == pressed && at.elapsed() < SAME_PRESS);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if std::mem::take(&mut this.press_closed_menu) || this.menu_is_open(&menu) {
                    this.close_menu(cx);
                } else {
                    this.show_menu(menu.clone(), window, cx);
                }
            }))
    }

    pub(super) fn menu_is_open(&self, menu: &BarMenu) -> bool {
        self.menu.as_ref() == Some(menu)
    }

    pub(super) fn show_menu(&mut self, menu: BarMenu, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(cx);
        match menu {
            BarMenu::Devices(kind) => {
                self.device_menu = Some(cx.new(|cx| DeviceMenu::new(kind, cx)));
            }
            BarMenu::More
                if on_phone(cx)
                    && self
                        .state
                        .read(cx)
                        .calls
                        .session
                        .as_ref()
                        .is_some_and(|s| s.camera_on) =>
            {
                let cameras = cx.new(|cx| DeviceMenu::new(CallDeviceKind::Camera, cx));
                cx.observe(&cameras, |_, _, cx| cx.notify()).detach();
                self.device_menu = Some(cameras);
            }
            BarMenu::Soundboard => {
                self.soundboard_menu = Some(cx.new(|cx| SoundboardMenu::new(window, cx)));
            }
            _ => {}
        }
        self.menu = Some(menu);
        cx.notify();
    }

    /// `menu` was left without choosing anything, or something was chosen in
    /// it, which may have opened another one.
    fn dismiss_menu(&mut self, menu: &BarMenu, cx: &mut Context<Self>) {
        if self.menu_is_open(menu) {
            self.close_menu(cx);
            self.dismissed = Some((menu.clone(), Instant::now()));
        }
    }

    /// Where the button of `menu` is: its own one, or the one its row moved to.
    fn menu_place(&self, menu: &BarMenu) -> Bounds<Pixels> {
        let places = self.menu_places.borrow();
        let find = |menu: &BarMenu| {
            places
                .iter()
                .find(|(placed, _)| placed == menu)
                .map(|(_, bounds)| *bounds)
        };
        let parent = match menu {
            BarMenu::Soundboard => find(&BarMenu::Activities),
            _ => None,
        };
        find(menu)
            .or(parent)
            .or_else(|| find(&BarMenu::More))
            .unwrap_or_default()
    }

    /// The chat toggle of the prescreen and the bar.
    pub(super) fn chat_button(&self, open: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        control_button(
            "call-chat",
            Icon::Message,
            open,
            if open { Tone::Primary } else { Tone::Neutral },
            chat_label(open),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_chat(cx)))
    }

    fn toggle_chat(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            if state.phone {
                state.show_chat_of_call(cx);
                return;
            }
            state.calls.chat_open = !state.calls.chat_open;
            cx.notify();
        });
    }

    /// The chevron of a split button that opens the device list of `kind`.
    pub(super) fn device_chevron(
        &self,
        kind: CallDeviceKind,
        tone: Tone,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (id, tip) = match kind {
            CallDeviceKind::Microphone => {
                ("bar-mic-devices", diddy_i18n::t!("Choose a microphone"))
            }
            CallDeviceKind::Speakers => ("bar-sound-devices", diddy_i18n::t!("Choose speakers")),
            CallDeviceKind::Camera => ("bar-camera-devices", diddy_i18n::t!("Choose a camera")),
        };
        let menu = BarMenu::Devices(kind);
        let open = self.menu_is_open(&menu);
        self.opens(chevron(id, tip, tone, open, cx), menu, cx)
    }

    /// The reactions offered in calls, five to a row. Faded while ours still shows,
    /// since another one would be ignored until it is gone.
    fn reaction_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let showing = self
            .state
            .read(cx)
            .calls
            .session
            .as_ref()
            .is_some_and(call_state::own_reaction_showing);
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        div()
            .flex()
            .flex_wrap()
            .children(
                diddy_core::CALL_REACTIONS
                    .iter()
                    .enumerate()
                    .map(|(index, (emoji, _))| {
                        let emoji = *emoji;
                        let cell = div()
                            .id(("reaction-emoji", index))
                            .size(fs(40.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(radius::SMALL)
                            .text_size(fs(22.))
                            .child(emoji);
                        if showing {
                            return cell.opacity(0.4);
                        }
                        focus::control(cell, &theme)
                            .cursor_pointer()
                            .hover(move |el| el.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_menu(cx);
                                run_command(&this.state, cx, |core| {
                                    core.send_call_reaction(emoji.to_owned())
                                });
                            }))
                    }),
            )
    }

    fn open_companion_dialog(&mut self, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let dialog = cx.new(|cx| CompanionDialog::new(state, cx));
        cx.subscribe(&dialog, |this, _, _: &CompanionDialogClosed, cx| {
            this.companion_dialog = None;
            cx.notify();
        })
        .detach();
        self.companion_dialog = Some(dialog);
        cx.notify();
    }

    /// Whether the camera button shows it as on: the phone's while it is the
    /// one in use (#90).
    fn camera_shown(&self, session: &CallSessionView, cx: &gpui::App) -> bool {
        let calls = &self.state.read(cx).calls;
        calls.phone_camera().unwrap_or(session.camera_on)
    }

    fn press_camera(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.state.read(cx).calls.session.clone() else {
            return;
        };
        let on = !self.camera_shown(&session, cx);
        let phone = self.state.read(cx).calls.phone_camera().is_some();
        if diddy_core::CAMERA_CAPTURE_AVAILABLE || phone {
            set_camera(&self.state, on, cx);
            return;
        }
        self.state.update(cx, |state, cx| {
            state.calls.fail(
                &session.room_id,
                diddy_i18n::t!("Camera capture is not available in this build.").into(),
            );
            cx.notify();
        });
    }

    fn mic_part(&self, muted: bool, cx: &mut Context<Self>) -> AnyElement {
        let tone = if muted { Tone::Critical } else { Tone::Neutral };
        let label = if muted {
            diddy_i18n::t!("Turn on microphone")
        } else {
            diddy_i18n::t!("Turn off microphone")
        };
        // The button only says so much while the key does the work.
        let tip = push_to_talk_key(cx).map_or_else(
            || with_key(label, super::MIC_KEY),
            |key| diddy_i18n::t!("Hold {{key}} to talk", key = key),
        );
        split(
            "bar-mic-split",
            control_button(
                "bar-mic",
                if muted { Icon::MicMute } else { Icon::Mic },
                muted,
                tone,
                tip,
                cx,
            )
            .size(px(self.bar.button_size))
            .on_click(cx.listener(|this, _, _, cx| press_microphone(&this.state, cx))),
            self.device_chevron(CallDeviceKind::Microphone, tone, cx),
            cx,
        )
        .into_any_element()
    }

    fn sound_part(&self, deafened: bool, cx: &mut Context<Self>) -> AnyElement {
        let tone = if deafened {
            Tone::Critical
        } else {
            Tone::Neutral
        };
        split(
            "bar-sound-split",
            control_button(
                "bar-sound",
                if deafened {
                    Icon::HeadphoneMute
                } else {
                    Icon::Headphone
                },
                deafened,
                tone,
                with_key(sound_label(deafened), super::SOUND_KEY),
                cx,
            )
            .size(px(self.bar.button_size))
            .on_click(cx.listener(|this, _, _, cx| press_sound(&this.state, cx))),
            self.device_chevron(CallDeviceKind::Speakers, tone, cx),
            cx,
        )
        .into_any_element()
    }

    fn camera_part(&self, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let tone = if on { Tone::Primary } else { Tone::Neutral };
        split(
            "bar-camera-split",
            control_button(
                "bar-camera",
                if on {
                    Icon::VideoCamera
                } else {
                    Icon::VideoCameraMute
                },
                on,
                tone,
                if on {
                    diddy_i18n::t!("Turn off camera")
                } else {
                    diddy_i18n::t!("Turn on camera")
                },
                cx,
            )
            .size(px(self.bar.button_size))
            .on_click(cx.listener(|this, _, _, cx| this.press_camera(cx))),
            self.device_chevron(CallDeviceKind::Camera, tone, cx),
            cx,
        )
        .into_any_element()
    }

    /// Its chevron is there before sharing too, so that the bar keeps its
    /// width when a share starts.
    fn share_part(&self, sharing: bool, cx: &mut Context<Self>) -> AnyElement {
        let tone = if sharing {
            Tone::Primary
        } else {
            Tone::Neutral
        };
        let open = self.menu_is_open(&BarMenu::Share);
        split(
            "bar-share-split",
            control_button(
                "bar-share",
                Icon::ScreenShare,
                sharing,
                tone,
                share_label(sharing),
                cx,
            )
            .on_click(
                cx.listener(move |this, _, _, cx| super::toggle_share(&this.state, sharing, cx)),
            ),
            self.opens(
                chevron(
                    "bar-share-options",
                    diddy_i18n::t!("Sharing options"),
                    tone,
                    open,
                    cx,
                ),
                BarMenu::Share,
                cx,
            ),
            cx,
        )
        .into_any_element()
    }

    /// A button that only opens `menu`; `lit` while something in it is on.
    fn menu_button(
        &self,
        id: &'static str,
        glyph: Icon,
        lit: bool,
        tip: &'static str,
        menu: BarMenu,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let on = lit || self.menu_is_open(&menu);
        let tone = if on { Tone::Primary } else { Tone::Neutral };
        let button = control_button(id, glyph, on, tone, tip, cx).size(px(self.bar.button_size));
        self.opens(button, menu, cx)
    }

    fn leave_button(
        &self,
        session: &CallSessionView,
        label_width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let label = call_state::leave_label(&session.status);
        let on_a_phone = on_phone(cx);
        let side = self.bar.button_size;
        let leave = h_flex()
            .id("bar-leave")
            .h(px(side))
            .w(px(side + label_width.unwrap_or(0.)))
            .gap(px(8.))
            .flex_none()
            .justify_center()
            .map(|el| {
                if on_a_phone {
                    el.rounded_full()
                } else {
                    el.rounded(radius::ROW)
                }
            })
            .bg(theme.danger)
            .text_color(theme.danger_foreground)
            .text_size(fs(font_size::BODY))
            .font_weight(FontWeight::SEMIBOLD);
        focus::control(leave, &theme)
            .cursor_pointer()
            .hover(|el| el.opacity(0.9))
            .active(|el| el.opacity(0.8))
            .child(icon(Icon::PhoneDown, px(if on_a_phone { 28. } else { 20. })).filled(true))
            .map(|el| {
                if label_width.is_some() {
                    el.child(label)
                } else {
                    el.tooltip(move |_, cx| Tooltip::text(label, cx))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if on_a_phone {
                    // The screen goes while the call ends.
                    phone::go_back(window, cx);
                }
                run_command(&this.state, cx, |core| core.leave_call())
            }))
    }

    /// The bar for `width` pixels, with what there is to tell above it.
    pub(super) fn controls(
        &mut self,
        session: &CallSessionView,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let chat_open = state.calls.chat_open;
        // While our phone sends them, the buttons show and work the phone's
        // microphone and camera (#90).
        let companion = state.calls.companion.clone();
        let muted = state
            .calls
            .phone_microphone()
            .map_or(session.muted, |on| !on);
        let camera = self.camera_shown(session, cx);
        let scale = f32::from(window.rem_size()) / 16.;
        let label = leave_label_width(scale);
        let phone = on_phone(cx);
        let bar = if phone {
            layout::phone_bar_layout(width)
        } else {
            layout::bar_layout(width, label)
        };
        if self.bar != bar {
            // Buttons came or went, and with them the places of their menus.
            self.menu_places.borrow_mut().clear();
            self.bar = bar.clone();
        }
        let plugin_lit =
            plugin_page::views(cx).any(|(_, view)| view.button.as_ref().is_some_and(|b| b.lit));
        let hand = call_state::own_hand_raised(session);
        let hidden_lit = companion.as_ref().is_some_and(phone_busy)
            || (!bar.shows(BarItem::Activities) && plugin_lit)
            || (!bar.shows(BarItem::Reactions) && hand);
        let toasts = self.toasts(session, companion.as_ref(), width, cx);
        let muted_talk = self.muted_talk_toast(session, width, cx);

        let card = if phone {
            // Loose buttons over the width of the screen, as in the calls of the system.
            h_flex()
                .flex_none()
                .w_full()
                .max_w(px(layout::PHONE_BAR_MOST))
                .justify_between()
        } else {
            control_card(&theme)
        };
        let mut card = card.child(self.mic_part(muted, cx));
        if bar.shows(BarItem::Sound) {
            card = card.child(self.sound_part(session.deafened, cx));
        }
        card = card.child(self.camera_part(camera, cx));
        if bar.shows(BarItem::Share) {
            card = card.child(self.share_part(session.screen_sharing, cx));
        }
        if bar.shows(BarItem::Reactions) {
            card = card.child(self.menu_button(
                "bar-reactions",
                Icon::Smile,
                hand,
                if hand {
                    diddy_i18n::t!("Reactions (your hand is raised)")
                } else {
                    diddy_i18n::t!("Reactions")
                },
                BarMenu::Reactions,
                cx,
            ));
        }
        if bar.shows(BarItem::Activities) {
            card = card.child(self.menu_button(
                "bar-activities",
                Icon::Category,
                plugin_lit || self.menu_is_open(&BarMenu::Soundboard),
                diddy_i18n::t!("Soundboard and plugins"),
                BarMenu::Activities,
                cx,
            ));
        }
        if bar.shows(BarItem::Chat) {
            card = card.child(self.chat_button(chat_open, cx));
        }
        let card = card
            .child(self.menu_button(
                "bar-more",
                Icon::HorizontalDots,
                hidden_lit,
                diddy_i18n::t!("More"),
                BarMenu::More,
                cx,
            ))
            .when(!phone, |card| card.child(divider(&theme)))
            .child(self.leave_button(session, bar.leave_label.then_some(label), cx));
        v_flex()
            .relative()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .pt(px(if phone { 12. } else { 4. }))
            .px(px(if phone { layout::PHONE_BAR_MARGIN } else { 16. }))
            // The home indicator brings enough space of its own.
            .pb(crate::views::phone::home_indicator().max(px(16.)))
            .children(toasts)
            .child(card)
            .children(muted_talk.map(|hint| hint.bottom(relative(1.))))
            .into_any_element()
    }

    /// What the running call has to tell, one line each.
    fn toasts(
        &mut self,
        session: &CallSessionView,
        companion: Option<&CompanionView>,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let phone = on_phone(cx);
        let toast = |text, warning| toast_line(text, warning, width, phone, &theme);
        let action = |id, label| toast_action(id, label, &theme);
        // A problem that went away is told again if it comes back.
        if session.mic_problem.is_none() {
            self.dismissed_mic_problem = None;
        }
        if session.notice.is_none() {
            self.dismissed_notice = None;
        }
        let mut toasts = Vec::new();
        if let Some(problem) = session
            .mic_problem
            .filter(|problem| self.dismissed_mic_problem != Some(*problem))
        {
            let settings = call_state::mic_settings_url(problem, std::env::consts::OS);
            toasts.push(
                toast(
                    call_state::mic_problem_text(problem).into(),
                    problem != MicProblem::Processing,
                )
                .children(settings.map(|url| {
                    action("mic-settings", diddy_i18n::t!("Open settings").into())
                        .on_click(move |_, _, cx| cx.open_url(url))
                }))
                .child(
                    action("mic-ok", diddy_i18n::t!("OK").into()).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.dismissed_mic_problem = Some(problem);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
            );
        }
        if let Some(view) = companion {
            let (text, warning, button) = bar_line(view);
            toasts.push(
                toast(text.into(), warning)
                    .child(
                        action("phone-line-button", LineButton::label(button).into())
                            // Cancelling, disconnecting and "OK" all let go of it.
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.read(cx).core().end_companion()
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(text) =
            call_state::unverified_device_hint(session, self.dismissed_unverified_hint)
        {
            toasts.push(
                toast(text.into(), false)
                    .child(
                        action("unverified-ok", diddy_i18n::t!("OK").into()).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.dismissed_unverified_hint = true;
                                cx.notify();
                            },
                        )),
                    )
                    .into_any_element(),
            );
        }
        if let Some((line, warning)) = call_state::system_sound_line(&session.system_sound) {
            toasts.push(toast(line.into(), warning).into_any_element());
        }
        let error = self.state.read(cx).calls.error_in(&session.room_id);
        if let Some(error) = error.map(str::to_owned) {
            toasts.push(
                toast(error.into(), true)
                    .child(
                        action("call-error-ok", diddy_i18n::t!("OK").into()).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.state.update(cx, |state, cx| {
                                    state.calls.clear_error();
                                    cx.notify();
                                });
                            },
                        )),
                    )
                    .into_any_element(),
            );
        }
        if let Some(notice) = session
            .notice
            .filter(|notice| self.dismissed_notice != Some(*notice))
        {
            toasts.push(
                toast(call_state::notice_text(notice).into(), true)
                    .child(
                        action("notice-ok", diddy_i18n::t!("OK").into()).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.dismissed_notice = Some(notice);
                                cx.notify();
                            },
                        )),
                    )
                    .into_any_element(),
            );
        }
        toasts
    }

    /// "You are muted", while somebody talks into a muted microphone. It floats, so that the
    /// tiles keep their size when it goes, as wide as `width` at most on a phone. The caller puts
    /// it at a height.
    pub(super) fn muted_talk_toast(
        &self,
        session: &CallSessionView,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !muted_hint(session, &self.state.read(cx).calls, cx) {
            return None;
        }
        let theme = cx.theme().clone();
        let phone = on_phone(cx);
        let line = toast_line(
            diddy_i18n::t!("You are muted, nobody hears you.").into(),
            true,
            width,
            phone,
            &theme,
        )
        // It lies over tiles, which a press on it must not reach.
        .occlude()
        .child(
            toast_action(
                "muted-talk-unmute",
                diddy_i18n::t!("Turn on microphone").into(),
                &theme,
            )
            .on_click(cx.listener(|this, _, _, cx| press_microphone(&this.state, cx))),
        );
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .px(px(if phone { layout::PHONE_BAR_MARGIN } else { 16. }))
                .child(line),
        )
    }

    /// The rows of the soundboard and of each plugin that supplies a button.
    fn activity_rows(&self, mut menu: ContextMenu, cx: &mut Context<Self>) -> ContextMenu {
        menu = menu.item_with_icon(
            diddy_i18n::t!("Soundboard"),
            Icon::VolumeHigh,
            cx.listener(|this, _, window, cx| this.show_menu(BarMenu::Soundboard, window, cx)),
        );
        let buttons: Vec<_> = plugin_page::views(cx)
            .filter_map(|(id, view)| Some((id.to_owned(), view.button.clone()?)))
            .collect();
        for (plugin, button) in buttons {
            let press = button.press;
            menu = menu
                .item_with_icon(
                    button.label,
                    plugin_icon(&button.icon),
                    cx.listener(move |this, _, window, cx| match &press {
                        ButtonPress::Action(id) => {
                            plugin_page::press(plugin.clone(), id.clone(), None, cx).detach();
                        }
                        ButtonPress::Dialog(spec) => {
                            this.open_plugin_dialog(plugin.clone(), spec.clone(), window, cx);
                        }
                    }),
                )
                .filled(button.lit)
                .checked(button.lit);
        }
        menu
    }

    /// The options of a screen share: also the rows of "More" where the bar
    /// has no room for the button.
    fn share_rows(
        &self,
        mut menu: ContextMenu,
        sharing: bool,
        cx: &mut Context<Self>,
    ) -> ContextMenu {
        // Hidden where the system sound cannot be captured.
        if diddy_core::system_audio_supported() {
            let on = crate::settings::get(cx).share_system_sound;
            menu = menu
                .item_with_icon(
                    diddy_i18n::t!("Share system sound"),
                    if on {
                        Icon::VolumeHigh
                    } else {
                        Icon::VolumeMute
                    },
                    move |_, _, cx| {
                        crate::settings::edit(cx, |s| s.share_system_sound = !on);
                    },
                )
                .checked(on);
        }
        // A running share keeps the rate it was started with, and a phone has one of its own.
        if !sharing && !cfg!(target_os = "ios") {
            let on = crate::settings::get(cx).share_smooth;
            menu = menu
                .item_with_icon(
                    diddy_i18n::t!("Smooth motion (30 fps)"),
                    Icon::Play,
                    move |_, _, cx| crate::settings::edit(cx, |s| s.share_smooth = !on),
                )
                .checked(on);
        }
        if sharing {
            menu = menu.item_with_icon(
                if self.preview_hidden {
                    diddy_i18n::t!("Show preview")
                } else {
                    diddy_i18n::t!("Hide preview")
                },
                Icon::Eye,
                cx.listener(|this, _, _, cx| {
                    this.preview_hidden = !this.preview_hidden;
                    cx.notify();
                }),
            );
        }
        menu.separator()
            .item_with_icon(
                share_label(sharing),
                Icon::ScreenShare,
                cx.listener(move |this, _, _, cx| super::toggle_share(&this.state, sharing, cx)),
            )
            .map(|menu| if sharing { menu.danger() } else { menu })
    }

    fn more_menu(
        &self,
        menu: ContextMenu,
        session: &CallSessionView,
        cx: &mut Context<Self>,
    ) -> ContextMenu {
        let bar: &BarLayout = &self.bar;
        let state = self.state.read(cx);
        let companion = state.calls.companion.clone();
        let chat_open = state.calls.chat_open;
        let mut menu = menu;
        if !bar.shows(BarItem::Sound) {
            menu = menu.item_with_icon(
                sound_label(session.deafened),
                if session.deafened {
                    Icon::HeadphoneMute
                } else {
                    Icon::Headphone
                },
                cx.listener(|this, _, _, cx| press_sound(&this.state, cx)),
            );
        }
        let cameras = self
            .device_menu
            .as_ref()
            .map_or(0, |devices| devices.read(cx).device_count());
        if on_phone(cx) && call_state::offers_camera_switch(session.camera_on, cameras) {
            menu =
                menu.item_with_icon(diddy_i18n::t!("Switch camera"), Icon::Reload, |_, _, cx| {
                    super::devices::switch_camera(cx)
                });
        }
        if bar.speakers_in_more {
            menu = menu
                .item_with_icon(
                    diddy_i18n::t!("Choose speakers"),
                    Icon::VolumeHigh,
                    cx.listener(|this, _, window, cx| {
                        this.show_menu(BarMenu::Devices(CallDeviceKind::Speakers), window, cx);
                    }),
                )
                .separator();
        }
        if !bar.shows(BarItem::Share) {
            menu = self
                .share_rows(menu, session.screen_sharing, cx)
                .separator();
        }
        if !bar.shows(BarItem::Reactions) {
            menu = menu.item_with_icon(
                diddy_i18n::t!("Reactions"),
                Icon::Smile,
                cx.listener(|this, _, window, cx| this.show_menu(BarMenu::Reactions, window, cx)),
            );
        }
        if !bar.shows(BarItem::Chat) {
            menu = menu.item_with_icon(
                chat_label(chat_open),
                Icon::Message,
                cx.listener(|this, _, _, cx| this.toggle_chat(cx)),
            );
        }
        if !bar.shows(BarItem::Activities) {
            menu = self.activity_rows(menu.separator(), cx);
        }
        let mut menu = menu.separator();
        // A phone is itself what a computer would ask for.
        if !on_phone(cx) {
            menu = menu
                .item_with_icon(
                    button_label(companion.as_ref()),
                    Icon::Phone,
                    cx.listener(|this, _, _, cx| this.open_companion_dialog(cx)),
                )
                .checked(companion.as_ref().is_some_and(phone_busy));
        }
        menu.item_with_icon(
            diddy_i18n::t!("Spotlight view"),
            Icon::Pin,
            cx.listener(|this, _, _, cx| this.toggle_spotlight(cx)),
        )
        .checked(self.focus.is_some())
        .separator()
        .item_with_icon(
            diddy_i18n::t!("Call settings"),
            Icon::Setting,
            |_, window, cx| {
                window.dispatch_action(super::super::settings::OpenSettings.boxed_clone(), cx);
            },
        )
    }

    /// The menu that is open, next to the control it came from.
    pub(super) fn open_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.clone()?;
        let place = self.menu_place(&menu);
        let above: Point<Pixels> = point(place.center().x, place.top() - MENU_GAP);
        let dismiss = {
            let (this, menu) = (cx.weak_entity(), menu.clone());
            move |_: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |this, cx| this.dismiss_menu(&menu, cx))
                    .ok();
            }
        };
        let session = self.state.read(cx).calls.session.clone();
        // A list of commands starts at the left edge of its button.
        let list = |dismiss| {
            ContextMenu::new(point(place.left(), place.top() - MENU_GAP), dismiss)
                .above()
                .max_width(px(360.))
        };
        Some(match menu {
            BarMenu::Devices(_) => popover(
                "call-device-menu",
                above,
                Anchor::BottomCenter,
                px(300.),
                dismiss,
                self.device_menu.clone()?,
            ),
            BarMenu::Soundboard => popover(
                "call-soundboard-menu",
                above,
                Anchor::BottomCenter,
                px(MENU_WIDTH),
                dismiss,
                self.soundboard_menu.clone()?,
            ),
            BarMenu::Share => self
                .share_rows(list(dismiss), session?.screen_sharing, cx)
                .into_any_element(),
            BarMenu::Activities => self.activity_rows(list(dismiss), cx).into_any_element(),
            BarMenu::More => self
                .more_menu(list(dismiss), &session?, cx)
                .into_any_element(),
            BarMenu::People => {
                let session = session?;
                popover(
                    "call-people-menu",
                    point(place.right(), place.bottom() + MENU_GAP),
                    Anchor::TopRight,
                    px(300.),
                    dismiss,
                    self.people_list(&session, cx),
                )
            }
            BarMenu::Reactions => {
                let raised = call_state::own_hand_raised(&session?);
                let theme = cx.theme().clone();
                let hover = theme.list_hover;
                let hand = focus::control(
                    h_flex()
                        .id("reaction-hand")
                        .min_h(fs(36.))
                        .px(px(8.))
                        .gap(px(10.))
                        .rounded(radius::SMALL)
                        .text_size(fs(font_size::BODY))
                        .font_weight(FontWeight::MEDIUM),
                    &theme,
                )
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .when(raised, |el| el.bg(theme.primary_container))
                .child(div().text_size(fs(20.)).child("\u{270b}"))
                .child(call_state::hand_label(raised))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_menu(cx);
                    run_command(&this.state, cx, |core| core.set_call_hand_raised(!raised));
                }));
                let scale = theme_scale(cx);
                popover(
                    "call-reactions-menu",
                    above,
                    Anchor::BottomCenter,
                    // Five to a row.
                    px(5. * 40. * scale + 18.),
                    dismiss,
                    v_flex()
                        .child(hand)
                        .child(div().h(px(1.)).my(px(8.)).bg(theme.border))
                        .child(self.reaction_picker(cx)),
                )
            }
            BarMenu::PluginChoice(plugin, index) => {
                let below = point(place.left(), place.bottom() + MENU_GAP);
                self.plugin_choice_menu(&plugin, index, below, dismiss, cx)
            }
        })
    }
}

/// The key to hold for talking, while push to talk is on.
fn push_to_talk_key(cx: &gpui::App) -> Option<String> {
    let settings = crate::settings::get(cx);
    crate::push_to_talk::starts_closed(cx).then(|| key_name(&settings.push_to_talk_key))
}

/// How much larger than usual text is.
fn theme_scale(cx: &gpui::App) -> f32 {
    f32::from(crate::theme::text_scale(cx)) / 100.
}

/// The room for the word on the red button, with its gap and padding; the same
/// for both words, so that the bar stays where it is when a ring is answered.
fn leave_label_width(scale: f32) -> f32 {
    let letters = [
        diddy_i18n::t!("Leave").chars().count(),
        diddy_i18n::t!("Cancel").chars().count(),
    ];
    letters.into_iter().max().unwrap_or(0) as f32 * 7.4 * scale + 24.
}

fn phone_busy(view: &CompanionView) -> bool {
    matches!(
        view.phase,
        CompanionPhase::Waiting | CompanionPhase::Connected
    )
}

fn chat_label(open: bool) -> &'static str {
    if open {
        diddy_i18n::t!("Close Chat")
    } else {
        diddy_i18n::t!("Open Chat")
    }
}

pub(super) fn sound_label(deafened: bool) -> &'static str {
    if deafened {
        diddy_i18n::t!("Turn On Sound")
    } else {
        diddy_i18n::t!("Turn Off Sound")
    }
}

pub(super) fn share_label(sharing: bool) -> &'static str {
    if sharing {
        diddy_i18n::t!("Stop sharing")
    } else {
        diddy_i18n::t!("Share screen")
    }
}
