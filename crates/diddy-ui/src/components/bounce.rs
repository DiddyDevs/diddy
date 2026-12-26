//! Lets a list on a phone give way at its ends, see [`crate::phone_model::bounce`].

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, DispatchPhase, ElementId, Entity, HitboxBehavior, ListState, Pixels,
    ScrollEvent, ScrollHandle, ScrollSource, TouchPhase, UniformListScrollHandle, Window, canvas,
    div, point, px,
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

impl Scrolls {
    /// A list with `below` left free under its last row, for what floats over it there. It has to
    /// be said: what the list tells its scrollbar leaves it out, and taken for the end that place
    /// would keep the last rows covered.
    pub fn list(list: ListState, below: Pixels) -> Self {
        Self(Rc::new(move || list_room(&list, below)))
    }
}

/// How far `list` can still scroll with `below` left free under its last row.
pub fn list_room(list: &ListState, below: Pixels) -> Room {
    let count = list.item_count();
    let bottom = list.viewport_bounds().bottom();
    let place = if list.logical_scroll_top().item_ix >= count {
        Place::End {
            overflows: list.is_scrolled_to_end().is_some(),
        }
    } else {
        Place::Within {
            above: -f32::from(list.scroll_px_offset_for_scrollbar().y),
            last: list
                .bounds_for_item(count - 1)
                .map(|last| (last.bottom() - bottom).into()),
        }
    };
    room_with_clearance(
        place,
        list.max_offset_for_scrollbar().y.into(),
        below.into(),
    )
}

/// Where a list is.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// It keeps to its end. Whether there is more than fits.
    End { overflows: bool },
    /// So much of it is `above` the view, and the end of its `last` row so far below the foot of
    /// it, or above it if that is negative. A row that far down may not be measured yet.
    Within { above: f32, last: Option<f32> },
}

/// `most` is how far the rows alone could scroll.
fn room_with_clearance(place: Place, most: f32, below: f32) -> Room {
    match place {
        Place::End { overflows } => Room {
            up: if most > 0. || overflows {
                most + below
            } else {
                0.
            },
            down: 0.,
        },
        Place::Within { above, last } => Room {
            up: above,
            down: last.unwrap_or(most - above).max(-below) + below,
        },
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 1000 px of messages in a view of 800, with the 90 px of a composer over its foot.
    fn scrolled(above: f32) -> Room {
        let last = Some(1000. - above - 800.);
        room_with_clearance(Place::Within { above, last }, 200., 90.)
    }

    #[test]
    fn a_list_scrolls_until_its_last_row_is_clear_of_what_floats_over_it() {
        assert_eq!(scrolled(0.).down, 290.);
        // The last row is at the foot of the view, under the composer: not the end yet.
        assert_eq!(scrolled(200.).down, 90.);
        assert_eq!(scrolled(250.).down, 40.);
        assert_eq!(scrolled(290.).down, 0.);
        assert_eq!(scrolled(250.).up, 250.);
    }

    #[test]
    fn a_list_at_its_end_can_go_back_all_the_way() {
        let end = |overflows, most| room_with_clearance(Place::End { overflows }, most, 90.);
        assert_eq!((end(true, 200.).up, end(true, 200.).down), (290., 0.));
        // The rows would fit without the composer, and do not with it.
        assert_eq!((end(true, 0.).up, end(true, 0.).down), (90., 0.));
        assert_eq!((end(false, 0.).up, end(false, 0.).down), (0., 0.));
    }

    #[test]
    fn rows_too_far_down_to_be_measured_are_still_to_come() {
        let place = Place::Within {
            above: 500.,
            last: None,
        };
        assert_eq!(room_with_clearance(place, 3000., 90.).down, 2590.);
    }
}
