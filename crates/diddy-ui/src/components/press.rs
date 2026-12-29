//! What a finger rests on is lit, as rows and buttons of the system are.
//!
//! GPUI tells of a tap only once the finger is lifted, press and release in one, so its
//! `active` style never shows on a phone. The start of a touch comes at once though, as an offer
//! to drag: that is what lights an element here.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, DispatchPhase, Hsla, LongPressEvent, MouseUpEvent, Pixels, ScrollEvent, Size,
    TouchDragEvent, TouchPhase, Window, canvas, fill, px,
};

use crate::theme::Theme;

/// A finger that starts to scroll has moved by then, so that lists do not flicker under it.
const HOLD_BACK: Duration = Duration::from_millis(70);

/// How long a short tap shows.
const LINGER: Duration = Duration::from_millis(120);

/// A light that nothing put out, such as after a touch the system took over.
const FORGOTTEN: Duration = Duration::from_millis(1500);

thread_local! {
    static PRESS: Cell<Press> = const {
        Cell::new(Press { turn: 0, lit: false, on: None })
    };
}

/// The touch the lights are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Press {
    /// Counts the touches, so that what an earlier one left behind does not end a later one.
    turn: u64,
    lit: bool,
    /// The parent path distinguishes equal-sized siblings. A horizontal
    /// slide keeps the same target even though its x coordinate changes.
    on: Option<(u64, Pixels, Size<Pixels>)>,
}

impl Press {
    fn cancel(self) -> Self {
        Self {
            turn: self.turn + 1,
            lit: false,
            on: None,
        }
    }
}

fn cancel(window: &mut Window) {
    let press = PRESS.get();
    PRESS.set(press.cancel());
    if press.lit {
        window.refresh();
    }
}

/// Lights what was touched last, or puts the light out, unless there was another touch since.
fn light(turn: u64, lit: bool, window: &mut Window) {
    let press = PRESS.get();
    if press.turn == turn && press.lit != lit {
        PRESS.set(Press { lit, ..press });
        window.refresh();
    }
}

fn later(turn: u64, lit: bool, after: Duration, window: &Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(after).await;
            cx.update(|window, _| light(turn, lit, window)).ok();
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
                    let turn = PRESS.get().turn + 1;
                    PRESS.set(Press {
                        turn,
                        lit: false,
                        on: None,
                    });
                    later(turn, true, HOLD_BACK, window, cx);
                    later(turn, false, FORGOTTEN, window, cx);
                }
                // Somebody held on to the touch. If it was a tap, that follows.
                if phase == DispatchPhase::Capture {
                    match event.phase {
                        TouchPhase::Cancelled => cancel(window),
                        TouchPhase::Ended => light(PRESS.get().turn, false, window),
                        _ => {}
                    }
                }
            });
            window.on_mouse_event(|_: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && window.last_input_was_touch() {
                    let turn = PRESS.get().turn;
                    light(turn, true, window);
                    later(turn, false, LINGER, window, cx);
                }
            });
            window.on_mouse_event(|_: &ScrollEvent, phase, window, _| {
                if phase == DispatchPhase::Capture {
                    cancel(window);
                }
            });
            window.on_mouse_event(|event: &LongPressEvent, phase, window, _| {
                if phase == DispatchPhase::Capture && event.phase == TouchPhase::Started {
                    cancel(window);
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
            let parent = window.with_global_id("press-mark".into(), |id, _| {
                let mut hash = DefaultHasher::new();
                id.hash(&mut hash);
                hash.finish()
            });
            let place = (parent, bounds.top(), bounds.size);
            let press = PRESS.get();
            if press.lit && press.on == Some(place) {
                window.paint_quad(fill(bounds, color).corner_radii(radius));
            }
            window.on_mouse_event(move |event: &TouchDragEvent, phase, window, _| {
                let press = PRESS.get();
                if phase == DispatchPhase::Bubble
                    && event.phase == TouchPhase::Started
                    && press.on.is_none()
                    && hitbox.is_hovered(window)
                {
                    PRESS.set(Press {
                        on: Some(place),
                        ..press
                    });
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[test]
fn cancel_before_the_delay_invalidates_the_timer() {
    let press = Press {
        turn: 8,
        lit: false,
        on: None,
    };
    let cancelled = press.cancel();
    assert_ne!(cancelled.turn, press.turn);
    assert!(!cancelled.lit);
}
