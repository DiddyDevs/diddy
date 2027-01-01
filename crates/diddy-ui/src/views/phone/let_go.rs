//! A drag over the messages, or over the results of a search, puts the keyboard of a phone away,
//! see [`crate::phone_model::let_go`].

use gpui::prelude::*;
use gpui::{
    App, DispatchPhase, Empty, HitboxBehavior, ScrollEvent, ScrollSource, TouchPhase, Window,
    canvas, px,
};

use super::{keyboard_shown, on_root};
use crate::phone_model::let_go::{LetGo, Way};

/// Fills what can be dragged, which has to be `relative`, and does nothing on a computer. It has
/// to be drawn before what keeps drags for itself, as [`bounce`](crate::components::bounce) does
/// at the ends of a list: capture listeners run in the order they were painted.
pub fn lets_go_of_keyboard(id: &'static str, way: Way) -> impl IntoElement {
    Area { id, way }
}

#[derive(IntoElement)]
struct Area {
    id: &'static str,
    way: Way,
}

impl RenderOnce for Area {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !crate::state::on_phone(cx) {
            return Empty.into_any_element();
        }
        // Each area its own: what lies under a search is still drawn, and listens too.
        let state = window.use_keyed_state(self.id, cx, |_, _| LetGo::default());
        let way = self.way;
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || event.source != ScrollSource::Touch {
                        return;
                    }
                    let on_it = (event.touch_phase == TouchPhase::Started
                        && hitbox.should_handle_scroll(window))
                    .then_some(way);
                    let by = event.delta.pixel_delta(px(20.));
                    let by = (by.x.into(), by.y.into());
                    let keyboard = keyboard_shown(window);
                    // The event goes on: the list scrolls with the same finger.
                    let leaves = state.update(cx, |state, _| {
                        state.step(event.touch_phase, by, on_it, keyboard)
                    });
                    if leaves {
                        on_root(window, cx, |root, window, cx| {
                            root.focus_what_shows(window, cx)
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}
