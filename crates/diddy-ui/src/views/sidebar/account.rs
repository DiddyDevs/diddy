//! The account panel under the room list, with the account menu and the
//! choice of call devices that open from it.

use diddy_core::Presence;
use diddy_core::settings::CallDeviceKind;
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Context, Div, FontWeight, Hsla, Stateful, Window, anchored, deferred, div,
    point, px,
};

use super::Sidebar;
use crate::avatar_motion_model::AvatarPlace;
use crate::components::{
    self, Account, Avatar, StatusMenu, StatusMenuEvent, Tooltip, focus, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::views::call;
use crate::views::call_devices::{self, DevicePicker};
use crate::views::connections::OpenConnections;
use crate::views::settings::OpenSettings;

impl Sidebar {
    fn toggle_status_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.status_menu.take().is_some() {
            self.apply_status(None, cx);
            cx.notify();
            return;
        }
        let state = self.state.read(cx);
        let own = state.own_presence.clone();
        let user_id = state.own_user_id().unwrap_or_default().to_owned();
        let account = Account {
            name: own_display_name(state, &user_id),
            avatar: state.own_avatar_url.clone(),
            user_id,
        };
        self.pending_status = None;
        self.device_menu = None;
        let menu = cx.new(|cx| {
            StatusMenu::new(
                window,
                cx,
                account,
                own.presence,
                own.status_message.as_deref(),
            )
        });
        cx.subscribe_in(
            &menu,
            window,
            |this, _, event: &StatusMenuEvent, window, cx| match event {
                StatusMenuEvent::PresenceSelected(presence) => {
                    this.apply_status(Some(*presence), cx);
                    this.status_menu = None;
                    cx.notify();
                }
                // Sending on every keystroke would spam the server.
                StatusMenuEvent::StatusMessageChanged(text) => {
                    this.pending_status = Some(text.clone())
                }
                StatusMenuEvent::ClearStatus => {
                    this.pending_status = Some(String::new());
                    this.apply_status(None, cx);
                }
                StatusMenuEvent::OpenSettings => {
                    this.status_menu = None;
                    window.dispatch_action(OpenSettings.boxed_clone(), cx);
                    cx.notify();
                }
                StatusMenuEvent::OpenConnections => {
                    this.status_menu = None;
                    window.dispatch_action(OpenConnections.boxed_clone(), cx);
                    cx.notify();
                }
                StatusMenuEvent::SwitchAccount(id) => {
                    this.close_status_menu(cx);
                    this.switch_account(id.clone(), cx);
                }
                StatusMenuEvent::Close => this.close_status_menu(cx),
            },
        )
        .detach();
        self.status_menu = Some(menu);
        cx.notify();
    }

    /// Closes the account menu, sending a status message typed in it.
    fn close_status_menu(&mut self, cx: &mut Context<Self>) {
        if self.status_menu.take().is_some() {
            self.apply_status(None, cx);
            cx.notify();
        }
    }

    /// Opens account `id` in place of the current one, as the connections
    /// dialog does.
    fn switch_account(&mut self, id: String, cx: &mut Context<Self>) {
        let switch = self
            .state
            .update(cx, |state, cx| state.open_account(id, cx));
        cx.spawn(async move |this, cx| {
            let result = switch.await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.notice = Some(format!("{err:#}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the device menu of `kind` above its chevron, or closes it.
    fn toggle_device_menu(&mut self, kind: CallDeviceKind, cx: &mut Context<Self>) {
        let open = self.device_menu.as_ref().map(|(open, _)| *open);
        self.device_menu = None;
        if open != Some(kind) {
            self.close_status_menu(cx);
            self.device_menu = Some((kind, cx.new(|cx| DevicePicker::for_menu(kind, cx))));
        }
        cx.notify();
    }

    /// Sends the chosen presence (or the current one) with the typed status.
    fn apply_status(&mut self, presence: Option<Presence>, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let own = &state.own_presence;
        let message = self.pending_status.take();
        if presence.is_none() && message.is_none() {
            return;
        }
        let presence = presence.unwrap_or(own.presence);
        let message = message.or_else(|| own.status_message.clone());
        let request = state.core().set_presence(presence, message);
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("setting the presence failed: {err:#}");
            }
        })
        .detach();
    }

    /// The account and the switches one reaches for at any time: who one is
    /// and how one is seen, the microphone, the headphones and the settings.
    pub(super) fn render_account_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let call_panel = crate::views::call_panel(&self.state, cx);
        let account = self.render_account_button(&theme, cx);
        let mic = self.render_audio_switch(CallDeviceKind::Microphone, &theme, cx);
        let sound = self.render_audio_switch(CallDeviceKind::Speakers, &theme, cx);
        let settings = panel_button("footer-settings", Icon::Setting, theme.foreground, &theme)
            .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("User settings"), cx))
            .on_click(cx.listener(|_, _, window, cx| {
                window.dispatch_action(OpenSettings.boxed_clone(), cx);
            }));
        div()
            .flex_none()
            .p(px(8.))
            .child(
                v_flex()
                    .id("user-panel")
                    .w_full()
                    .rounded(radius::ROW)
                    .bg(theme.foreground.opacity(PANEL_FILL))
                    .overflow_hidden()
                    .children(call_panel)
                    .child(
                        h_flex()
                            .w_full()
                            .p(px(6.))
                            .gap(px(2.))
                            .child(account)
                            .child(mic)
                            .child(sound)
                            .child(settings),
                    ),
            )
            .into_any_element()
    }

    /// The own picture at the end of a phone's list header, which opens the account menu.
    pub(super) fn render_account_picture(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = state.own_user_id().unwrap_or_default().to_owned();
        let avatar = Avatar::new(own_display_name(state, &user_id))
            .seed(user_id)
            .place(AvatarPlace::Account)
            .image(state.own_avatar_url.clone())
            .size(px(32.))
            .presence(state.own_presence.presence)
            .presence_ring(theme.side_panel);
        let menu = self.status_menu.clone().map(|menu| {
            let close = cx.listener(|this, _, _, cx| {
                if !this.over_menu_button {
                    this.close_status_menu(cx);
                }
            });
            div().absolute().bottom_0().right_0().child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .offset(point(px(0.), px(8.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(div().on_mouse_down_out(close).child(menu)),
                )
                .with_priority(1),
            )
        });
        let button = div()
            .id("own-picture")
            .size(px(TOUCH_TARGET))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                this.over_menu_button = *hovered;
            }))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_status_menu(window, cx)))
            .child(avatar);
        div()
            .relative()
            .flex_none()
            .child(focus::control(button, &theme))
            .children(menu)
            .into_any_element()
    }

    /// Picture, name and status; a click opens the account menu.
    fn render_account_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let user_id = state.own_user_id().unwrap_or_default().to_owned();
        let own = &state.own_presence;
        let name = own_display_name(state, &user_id);
        let status = components::panel_status(own.presence, own.status_message.as_deref());
        let avatar = Avatar::new(name.clone())
            .seed(user_id)
            .place(AvatarPlace::Account)
            .image(state.own_avatar_url.clone())
            .size(px(34.))
            .presence(own.presence)
            .presence_ring(theme.sidebar.blend(theme.foreground.opacity(PANEL_FILL)));
        let hover = theme.list_hover;
        let button = h_flex()
            .id("own-status")
            .w_full()
            .h(fs(42.))
            .px(px(4.))
            .gap(px(10.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .when(self.status_menu.is_some(), |el| el.bg(hover))
            .hover(move |el| el.bg(hover))
            .when(self.status_menu.is_none(), |el| {
                el.tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Account and status"), cx))
            })
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                this.over_menu_button = *hovered;
            }))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_status_menu(window, cx)))
            .child(avatar)
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::BODY))
                            .line_height(fs(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::CAPTION))
                            .line_height(fs(16.))
                            .text_color(theme.muted_foreground)
                            .child(status),
                    ),
            );
        let menu = self.status_menu.clone().map(|menu| {
            above(
                menu,
                cx.listener(|this, _, _, cx| {
                    if !this.over_menu_button {
                        this.close_status_menu(cx);
                    }
                }),
            )
        });
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(focus::control(button, theme))
            .children(menu)
            .into_any_element()
    }

    /// The microphone or the headphones. In a call the button switches them,
    /// with an arrow beside it for the device; outside of one it opens the
    /// choice of the device. Nothing appears or moves under the pointer.
    fn render_audio_switch(
        &self,
        kind: CallDeviceKind,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let audio = self.state.read(cx).calls.shown_audio();
        let microphone = kind == CallDeviceKind::Microphone;
        let off = audio.map(|audio| {
            if microphone {
                audio.muted
            } else {
                audio.deafened
            }
        });
        let devices = call_devices::menu_title(kind).unwrap_or_default();
        let open = self
            .device_menu
            .as_ref()
            .filter(|(open, _)| *open == kind)
            .map(|(_, picker)| picker.clone());
        let (id, glyph, tip) = match (microphone, off) {
            (true, Some(true)) => (
                "footer-mic",
                Icon::MicMute,
                diddy_i18n::t!("Unmute microphone"),
            ),
            (true, Some(false)) => ("footer-mic", Icon::Mic, diddy_i18n::t!("Mute microphone")),
            (true, None) => ("footer-mic", Icon::Mic, devices),
            (false, Some(true)) => (
                "footer-deafen",
                Icon::HeadphoneMute,
                diddy_i18n::t!("Undeafen"),
            ),
            (false, Some(false)) => ("footer-deafen", Icon::Headphone, diddy_i18n::t!("Deafen")),
            (false, None) => ("footer-deafen", Icon::Headphone, devices),
        };
        let color = if off == Some(true) {
            theme.danger
        } else {
            theme.foreground
        };
        // Opens the devices and keeps the press from closing them again.
        let opens_devices = |el: Stateful<Div>, cx: &mut Context<Self>| {
            el.on_hover(cx.listener(|this, hovered: &bool, _, _| {
                this.over_menu_button = *hovered;
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_device_menu(kind, cx)))
        };
        let button =
            panel_button(id, glyph, color, theme).tooltip(move |_, cx| Tooltip::text(tip, cx));
        let (button, arrow) = match off {
            None => (
                opens_devices(
                    button.when(open.is_some(), |el| el.bg(theme.ghost_active)),
                    cx,
                ),
                None,
            ),
            Some(_) => {
                let state = self.state.clone();
                let button = button.on_click(move |_, _, cx| {
                    if microphone {
                        call::press_microphone(&state, cx);
                    } else {
                        call::press_sound(&state, cx);
                    }
                });
                let hover = theme.ghost_hover;
                let arrow = div()
                    .id(if microphone {
                        "footer-mic-devices"
                    } else {
                        "footer-sound-devices"
                    })
                    .flex_none()
                    .w(px(16.))
                    .h(px(BUTTON))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(theme.foreground.opacity(0.72))
                    .when(open.is_some(), |el| el.bg(theme.ghost_active))
                    .hover(move |el| el.bg(hover))
                    .tooltip(move |_, cx| Tooltip::text(devices, cx))
                    .child(icon(Icon::ChevronTop, px(14.)));
                (
                    button,
                    Some(focus::control(opens_devices(arrow, cx), theme)),
                )
            }
        };
        h_flex()
            .relative()
            .flex_none()
            .child(button)
            .children(arrow)
            .children(open.map(|menu| {
                above(
                    menu,
                    cx.listener(|this, _, _, cx| {
                        if !this.over_menu_button {
                            this.device_menu = None;
                            cx.notify();
                        }
                    }),
                )
            }))
            .into_any_element()
    }
}

/// How much the panel stands out from the list, of the text's colour.
const PANEL_FILL: f32 = 0.05;
const BUTTON: f32 = 30.;

fn panel_button(id: &'static str, glyph: Icon, color: Hsla, theme: &Theme) -> Stateful<Div> {
    let (hover, pressed) = (theme.ghost_hover, theme.ghost_active);
    let button = div()
        .id(id)
        .size(px(BUTTON))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(radius::SMALL)
        .cursor_pointer()
        .text_color(color.opacity(0.85))
        .hover(move |el| el.bg(hover).text_color(color))
        .active(move |el| el.bg(pressed))
        .child(icon(glyph, px(18.)));
    focus::control(button, theme)
}

/// `menu` floating 8 px above the top left corner of the element it is put
/// into, over everything else; `on_click_outside` runs on a mouse down
/// outside it.
fn above(
    menu: impl IntoElement,
    on_click_outside: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div().absolute().top_0().left_0().child(
        deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .offset(point(px(0.), px(-8.)))
                .snap_to_window_with_margin(px(8.))
                .child(div().on_mouse_down_out(on_click_outside).child(menu)),
        )
        .with_priority(1),
    )
}

/// The own display name, or the Matrix ID's local part until the profile has
/// loaded.
pub(crate) fn own_display_name(state: &AppState, user_id: &str) -> String {
    state.profile(user_id).map_or_else(
        || state_display_name(user_id),
        |profile| profile.name().to_owned(),
    )
}

/// The part before the colon of a Matrix ID, without the `@`, as the name
/// until the own profile is loaded.
fn state_display_name(user_id: &str) -> String {
    user_id
        .strip_prefix('@')
        .unwrap_or(user_id)
        .split(':')
        .next()
        .unwrap_or(user_id)
        .to_owned()
}
