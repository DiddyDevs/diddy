//! The call button of the room header and its menu.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Bounds, Context, Entity, MouseButton, Pixels, Window, canvas, div, point, px};

use crate::call_state;
use crate::components::{ContextMenu, IconButton};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs};

pub struct CallHeaderButton {
    state: Entity<AppState>,
    open: bool,
    /// The menu hangs under the button, whatever opened it.
    place: Rc<Cell<Bounds<Pixels>>>,
}

impl CallHeaderButton {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            open: false,
            place: Rc::default(),
        }
    }

    fn start(&mut self, video: bool, cx: &mut Context<Self>) {
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        super::start_call(&self.state, room_id, video, cx);
    }

    fn menu(&self, cx: &mut Context<Self>) -> ContextMenu {
        let elsewhere = {
            let state = self.state.read(cx);
            let room_id = state.selected_room.as_deref().unwrap_or_default();
            !call_state::answer_joins(state.calls.active_room(), room_id)
        };
        let place = self.place.get();
        let this = cx.weak_entity();
        let menu = ContextMenu::new(
            point(place.right(), place.bottom() + px(6.)),
            move |_, cx| {
                this.update(cx, |this, cx| {
                    this.open = false;
                    cx.notify();
                })
                .ok();
            },
        )
        .align_end()
        .item_with_icon(
            diddy_i18n::t!("Start voice call"),
            Icon::Phone,
            cx.listener(|this, _, _, cx| this.start(false, cx)),
        )
        .item_with_icon(
            diddy_i18n::t!("Start video call"),
            Icon::VideoCamera,
            cx.listener(|this, _, _, cx| this.start(true, cx)),
        );
        if !elsewhere {
            return menu;
        }
        menu.header(
            div()
                .max_w(px(240.))
                .px(px(8.))
                .py(px(4.))
                .text_size(fs(font_size::CAPTION))
                .text_color(cx.theme().warning)
                .child(diddy_i18n::text(call_state::START_ENDS_CALL)),
        )
    }
}

impl CallHeaderButton {
    /// Back to the call in the room, or how to start one.
    fn pressed(&mut self, here: bool, room_id: &str, cx: &mut Context<Self>) {
        if here {
            let room_id = room_id.to_owned();
            self.state
                .update(cx, |state, cx| state.show_call(room_id, cx));
            return;
        }
        self.open = true;
        cx.notify();
    }
}

impl Render for CallHeaderButton {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let calls = &state.calls;
        let room_id = state.selected_room.clone().unwrap_or_default();
        let here = calls.in_call(&room_id);
        let elsewhere = calls.active_room().is_some() && !here;
        // Where our power level does not let us start or join the call, the
        // button says why instead of failing with a 403 after the click.
        let blocked = calls.call_blocked_in(&room_id);
        let phone = state.phone;
        let success = cx.theme().success;
        // On a phone it leads back to the call, which lies over the chat.
        let enabled = (phone || !here) && blocked.is_none();
        let tip = match blocked {
            Some(reason) => reason,
            None if here => diddy_i18n::t!("You're in this call").to_owned(),
            None if elsewhere => diddy_i18n::t!("You're in another call").to_owned(),
            None => diddy_i18n::t!("Call").to_owned(),
        };
        let glyph = if phone {
            Icon::Phone
        } else {
            Icon::VideoCamera
        };
        let place = self.place.clone();
        let glass = phone.then(|| {
            let mut button =
                crate::views::phone::glass::Button::new("room-call", glyph, tip.clone());
            button.tint = here.then_some(success);
            button.enabled = enabled;
            let (this, room_id) = (cx.weak_entity(), room_id.clone());
            button.render(window, cx, move |_, cx| {
                this.update(cx, |this, cx| this.pressed(here, &room_id, cx))
                    .ok();
            })
        });
        let button = glass.flatten().unwrap_or_else(|| {
            IconButton::new("room-call", glyph, tip)
                .active(self.open)
                .tint((phone && here).then_some(success))
                .disabled(!enabled)
                .on_click(cx.listener(move |this, _, _, cx| this.pressed(here, &room_id, cx)))
                .into_any_element()
        });
        div()
            .relative()
            .flex_none()
            .child(
                canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(button)
            // A right-click opens the same menu: ringing everybody takes a
            // deliberate choice.
            .when(enabled && !here, |el| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.open = true;
                        cx.notify();
                    }),
                )
            })
            .children(self.open.then(|| self.menu(cx)))
    }
}
