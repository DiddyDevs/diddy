//! What a finger rests on is lit, as rows and buttons of the system are.
//!
//! GPUI tells of a tap only once the finger is lifted, press and release in one, so its
//! `active` style never shows on a phone. The start of a touch comes at once though, as an offer
//! to drag: that is what lights an element here.

use std::cell::RefCell;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, DispatchPhase, EntityId, Hsla, LongPressEvent, MouseUpEvent, Pixels, ScrollEvent,
    TouchDragEvent, TouchPhase, Window, canvas, fill, px,
};

use crate::phone_model::press::Press;
use crate::theme::Theme;

/// A finger that starts to scroll has moved by then, so that lists do not flicker under it.
const HOLD_BACK: Duration = Duration::from_millis(70);

/// How long a short tap shows.
const LINGER: Duration = Duration::from_millis(120);

/// A light that nothing put out, such as after a touch the system took over.
const FORGOTTEN: Duration = Duration::from_millis(1500);

thread_local! {
    static PRESS: RefCell<Press<EntityId>> = const { RefCell::new(Press::idle()) };
}

fn turn() -> u64 {
    PRESS.with_borrow(Press::turn)
}

/// Lights what was touched last, or puts the light out, unless there was another touch since.
fn light(turn: u64, lit: bool, cx: &mut App) {
    let views = PRESS.with_borrow_mut(|press| press.light(turn, lit));
    redraw(views, cx);
}

/// Not the whole window: that would draw the cached views again as well, with every tap.
fn redraw(views: Vec<EntityId>, cx: &mut App) {
    for view in views {
        cx.notify(view);
    }
}

fn later(turn: u64, lit: bool, after: Duration, window: &Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(after).await;
            cx.update(|_, cx| light(turn, lit, cx)).ok();
        })
        .detach();
}

/// Follows the touches of the window. Has to be drawn once, before everything else.
pub fn follow_touches() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|event: &TouchDragEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.phase == TouchPhase::Started {
                    let turn = PRESS.with_borrow_mut(Press::start);
                    later(turn, true, HOLD_BACK, window, cx);
                    later(turn, false, FORGOTTEN, window, cx);
                }
                // Somebody held on to the touch. If it was a tap, that follows.
                if phase == DispatchPhase::Capture
                    && matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled)
                {
                    light(turn(), false, cx);
                }
            });
            window.on_mouse_event(|_: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && window.last_input_was_touch() {
                    let turn = turn();
                    light(turn, true, cx);
                    later(turn, false, LINGER, window, cx);
                }
            });
            window.on_mouse_event(|_: &ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    redraw(PRESS.with_borrow_mut(Press::cancel), cx);
                }
            });
            window.on_mouse_event(|event: &LongPressEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.phase == TouchPhase::Started {
                    light(turn(), false, cx);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Lights its parent while a finger rests on it. The parent is positioned and clickable.
pub fn press_mark(theme: &Theme) -> impl IntoElement + use<> {
    rounded_press_mark(
        px(0.),
        theme
            .foreground
            .opacity(if theme.dark { 0.12 } else { 0.08 }),
    )
}

/// As [`press_mark`], for something with round corners.
pub fn rounded_press_mark(radius: Pixels, color: Hsla) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let place = (bounds.top(), bounds.size);
            let view = window.current_view();
            if PRESS.with_borrow_mut(|press| press.draw(place, view)) {
                window.paint_quad(fill(bounds, color).corner_radii(radius));
            }
            window.on_mouse_event(move |event: &TouchDragEvent, phase, window, _| {
                if event.phase != TouchPhase::Started {
                    return;
                }
                match phase {
                    DispatchPhase::Capture => {
                        PRESS.with_borrow_mut(|press| press.is_there(place, view));
                    }
                    DispatchPhase::Bubble => {
                        if hitbox.is_hovered(window) {
                            PRESS.with_borrow_mut(|press| press.touched(place));
                        }
                    }
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
