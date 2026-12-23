//! The call button of the room header and its "Start Call" menu.

use gpui::prelude::*;
use gpui::{Anchor, Context, Entity, FontWeight, MouseButton, Pixels, Point, Window, div, px};

use super::widgets::popover;
use crate::call_state;
use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

pub struct CallHeaderButton {
    state: Entity<AppState>,
    menu: Option<Point<Pixels>>,
}

impl CallHeaderButton {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { state, menu: None }
    }

    fn start(&mut self, video: bool, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        super::start_call(&self.state, room_id, video, cx);
        cx.notify();
    }

    fn start_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let elsewhere = {
            let state = self.state.read(cx);
            let room_id = state.selected_room.as_deref().unwrap_or_default();
            !call_state::answer_joins(state.calls.active_room(), room_id)
        };
        let button = |id: &'static str, glyph: Icon, label: &'static str, solid: bool| {
            let (bg, fg) = if solid {
                (theme.success, theme.primary_foreground)
            } else {
                (theme.success_container, theme.success_on_container)
            };
            let on_success = if theme.dark {
                gpui::rgb(0x0f3d2a).into()
            } else {
                gpui::white()
            };
            h_flex()
                .id(id)
                .h(px(32.))
                .w_full()
                .gap(px(6.))
                .justify_center()
                .rounded(radius::CONTROL)
                .cursor_pointer()
                .bg(bg)
                .text_color(if solid { on_success } else { fg })
                .when(!solid, |el| {
                    el.border_1()
                        .border_color(theme.success.opacity(if theme.dark { 0.5 } else { 0.35 }))
                })
                .text_size(fs(font_size::BODY))
                .font_weight(FontWeight::MEDIUM)
                .hover(move |el| el.opacity(0.9))
                .child(icon(glyph, px(16.)).filled(true))
                .child(label)
        };
        popover(
            "start-call-menu",
            position,
            Anchor::TopRight,
            px(150.),
            cx,
            {
                let this = cx.weak_entity();
                move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    })
                    .ok();
                }
            },
            v_flex()
                .gap(px(8.))
                .p(px(0.))
                .child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(diddy_i18n::t!("Start Call")),
                )
                .when(elsewhere, |el| {
                    el.child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.warning)
                            .child(diddy_i18n::text(call_state::START_ENDS_CALL)),
                    )
                })
                .child(
                    button("start-voice", Icon::Phone, diddy_i18n::t!("Voice"), false)
                        .on_click(cx.listener(|this, _, _, cx| this.start(false, cx))),
                )
                .child(
                    button(
                        "start-video",
                        Icon::VideoCamera,
                        diddy_i18n::t!("Video"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.start(true, cx))),
                ),
        )
    }
}

impl Render for CallHeaderButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        let calls = &self.state.read(cx).calls;
        let room_id = self
            .state
            .read(cx)
            .selected_room
            .clone()
            .unwrap_or_default();
        let here = calls.in_call(&room_id);
        let elsewhere = calls.active_room().is_some() && !here;
        // Where our power level does not let us start or join the call, the
        // button says why instead of failing with a 403 after the click.
        let blocked = calls.call_blocked_in(&room_id);
        let tip = match &blocked {
            Some(reason) => reason.clone(),
            None if elsewhere => diddy_i18n::t!("You're in another call").to_owned(),
            None => diddy_i18n::t!("Call").to_owned(),
        };
        let enabled = !here && blocked.is_none();
        let open = self.menu.is_some();
        div()
            .id("room-call")
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .when(open, |el| el.bg(hover))
            .when(!enabled, |el| el.opacity(0.4))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        let mut position = event.position();
                        position.x += px(75.);
                        position.y += px(16.);
                        this.menu = Some(position);
                        cx.notify();
                    }))
                    // A right-click opens the same menu: ringing everybody
                    // takes a deliberate choice.
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                            let mut position = event.position;
                            position.x += px(75.);
                            position.y += px(16.);
                            this.menu = Some(position);
                            cx.notify();
                        }),
                    )
            })
            .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
            .child(icon(Icon::VideoCamera, px(20.)).filled(open))
            .children(self.menu.map(|position| self.start_menu(position, cx)))
    }
}
