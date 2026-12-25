//! Lets a list on a phone give way at its ends, see [`crate::phone_model::bounce`].

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, DispatchPhase, ElementId, Entity, HitboxBehavior, ListState, ScrollEvent,
    ScrollHandle, ScrollSource, TouchPhase, UniformListScrollHandle, Window, canvas, div, point,
    px,
};
use web_time::Instant;

use super::shifted::Shifted;
use crate::phone_model::bounce::{Bounce, Room};

/// What scrolls, and how far it still can.
pub struct Scrolls(Rc<dyn Fn() -> Room>);

impl From<ScrollHandle> for Scrolls {
    fn from(handle: ScrollHandle) -> Self {
        Self(Rc::new(move || {
            room(handle.offset().y.into(), handle.max_offset().y.into())
        }))
    }
}

impl From<UniformListScrollHandle> for Scrolls {
    fn from(handle: UniformListScrollHandle) -> Self {
        let base = handle.0.borrow().base_handle.clone();
        base.into()
    }
}

impl From<ListState> for Scrolls {
    fn from(list: ListState) -> Self {
        Self(Rc::new(move || {
            room(
                list.scroll_px_offset_for_scrollbar().y.into(),
                list.max_offset_for_scrollbar().y.into(),
            )
        }))
    }
}

/// `offset` is zero at the start and `-most` at the end.
fn room(offset: f32, most: f32) -> Room {
    Room {
        up: -offset,
        down: most + offset,
    }
}

/// `content`, which `scrolls`, in all the room its parent has. Nothing is added where there are
/// no fingers.
pub fn bounce(
    id: impl Into<ElementId>,
    scrolls: impl Into<Scrolls>,
    content: impl IntoElement,
) -> impl IntoElement {
    BounceBox {
        id: id.into(),
        scrolls: scrolls.into(),
        content: content.into_any_element(),
    }
}

#[derive(IntoElement)]
struct BounceBox {
    id: ElementId,
    scrolls: Scrolls,
    content: AnyElement,
}

impl RenderOnce for BounceBox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let frame = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden();
        if !crate::state::on_phone(cx) {
            return frame.child(self.content);
        }
        let state = window.use_keyed_state(self.id, cx, |_, _| Bounce::default());
        let still = cx.reduce_motion();
        let (at, moving) = state.update(cx, |bounce, _| bounce.frame(Instant::now(), still));
        if moving {
            window.request_animation_frame();
        }
        frame
            .child(Shifted::by(self.content, move |bounds| {
                point(px(0.), bounds.size.height * at)
            }))
            .child(fingers(state, self.scrolls))
    }
}

/// Listens before the list does.
fn fingers(state: Entity<Bounce>, scrolls: Scrolls) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, cx| {
            state.update(cx, |state, _| state.set_height(bounds.size.height.into()));
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || event.source != ScrollSource::Touch {
                    return;
                }
                // Behind a sheet or another screen it is not meant.
                let started = event.touch_phase == TouchPhase::Started;
                if started && !hitbox.should_handle_scroll(window) {
                    return state.update(cx, |state, _| state.is_not_touched());
                }
                if started {
                    crate::views::phone::moves(bounds);
                }
                let down = event.delta.pixel_delta(px(20.)).y.into();
                let room = (scrolls.0)();
                let taken = state.update(cx, |state, cx| {
                    let taken = state.step(event.touch_phase, down, room, Instant::now());
                    if taken {
                        cx.notify();
                    }
                    taken
                });
                if taken {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
