//! Lets fingers tap on bars as patiently as on those of the system, see
//! [`tap`](crate::phone_model::tap). GPUI's own taps stay for everything else.

use std::cell::Cell;

use gpui::prelude::*;
use gpui::{
    App, Bounds, DispatchPhase, HitboxBehavior, Pixels, PlatformInput, Point, ScrollEvent,
    ScrollSource, TouchDragEvent, TouchEvent, TouchId, TouchPhase, Window, canvas, point, px,
};

use super::layers;
use crate::phone_model::tap::{PATIENT, STRICT, Slip, Tap, is_beside_glide};

thread_local! {
    static TAP: Cell<Tap> = Cell::default();
    static SLIPS: Cell<Slip> = Cell::default();
    /// What scrolls or glides, and the layers when a finger moved it.
    static GLIDES: Cell<Option<(Bounds<Pixels>, u64)>> = const { Cell::new(None) };
    /// The tap this makes itself is under way: nobody holds on to that one.
    static TAPPING: Cell<bool> = const { Cell::new(false) };
    static BACK_BUTTON: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

fn change(step: impl FnOnce(&mut Tap)) {
    let mut tap = TAP.get();
    step(&mut tap);
    TAP.set(tap);
}

fn plain(at: Point<Pixels>) -> (f32, f32) {
    (at.x.into(), at.y.into())
}

/// A finger moves what lies in `area` from now on.
pub fn moves(area: Bounds<Pixels>) {
    GLIDES.set(Some((area, layers())));
}

/// GPUI tells of a finger that comes down while something glides as a pan that has not moved.
fn stops_a_glide(event: &ScrollEvent) -> bool {
    event.touch_phase == TouchPhase::Started && pixels(event) == point(px(0.), px(0.))
}

fn pixels(event: &ScrollEvent) -> Point<Pixels> {
    event.delta.pixel_delta(px(20.))
}

/// Follows the finger until it is lifted. Has to be drawn before everything that listens to
/// scrolling: capture listeners run in the order they were painted.
pub(super) fn follow(window: &mut Window) {
    window.on_mouse_event(|event: &ScrollEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || event.source != ScrollSource::Touch {
            return;
        }
        match event.touch_phase {
            TouchPhase::Started => {
                change(Tap::cancel);
                if !stops_a_glide(event) {
                    GLIDES.set(None);
                    return;
                }
                // Whoever moves from here on says so again.
                let on_it = GLIDES.take().map(|(area, when)| {
                    // What came over it since does not glide.
                    when == layers() && area.contains(&event.position)
                });
                if is_beside_glide(on_it, false) {
                    change(|tap| tap.hold(plain(event.position), STRICT));
                }
            }
            TouchPhase::Moved => change(|tap| tap.move_by(plain(pixels(event)))),
            TouchPhase::Ended => {
                change(|tap| tap.move_by(plain(pixels(event))));
                lift(window, cx);
            }
            TouchPhase::Cancelled => change(Tap::cancel),
        }
    });
    window.on_mouse_event(|event: &TouchDragEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        match event.phase {
            TouchPhase::Started => change(Tap::cancel),
            TouchPhase::Moved => change(|tap| tap.move_to(plain(event.position))),
            TouchPhase::Ended => {
                change(|tap| tap.move_to(plain(event.position)));
                lift(window, cx);
            }
            TouchPhase::Cancelled => change(Tap::cancel),
        }
    });
}

/// Makes the tap out of a touch that rests, so that it takes the way of every other one.
fn lift(window: &mut Window, cx: &mut App) {
    let mut tap = TAP.get();
    let tapped = tap.lift();
    TAP.set(tap);
    let Some((x, y)) = tapped else { return };
    // The window is busy with this event until it returns.
    window.defer(cx, move |window, cx| {
        TAPPING.set(true);
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            let touch = TouchEvent {
                id: TouchId(u64::MAX),
                phase,
                position: point(px(x), px(y)),
                predicted_position: None,
                force: None,
            };
            window.dispatch_event(PlatformInput::Touch(touch), cx);
        }
        TAPPING.set(false);
    });
}

/// Fills a bar that nothing scrolls or drags: a finger on it means one of its buttons, however
/// long it stays and whatever glides elsewhere.
pub fn patient() -> impl IntoElement {
    area(|_| ())
}

/// Fills the back button, for [`slipped`] to know where it is.
pub fn back_button_area() -> impl IntoElement {
    area(|bounds| BACK_BUTTON.set(Some(bounds)))
}

fn area(painted: impl Fn(Bounds<Pixels>) + 'static) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            painted(bounds);
            let on_drag = hitbox.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, _| {
                if phase == DispatchPhase::Capture
                    && event.source == ScrollSource::Touch
                    && stops_a_glide(event)
                    && hitbox.is_hovered(window)
                {
                    change(|tap| tap.hold(plain(event.position), PATIENT));
                }
            });
            window.on_mouse_event(move |event: &TouchDragEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble
                    && event.phase == TouchPhase::Started
                    && !TAPPING.get()
                    && !window.default_prevented()
                    && on_drag.is_hovered(window)
                {
                    // The touch is ours until it is lifted: no pan, no long press.
                    window.prevent_default();
                    change(|tap| tap.hold(plain(event.position), PATIENT));
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// What a step of the swipe back amounts to, see [`Slip`].
pub(super) fn slipped(event: &gpui::BackGestureEvent, window: &Window) -> gpui::BackGesturePhase {
    // UIKit says where the finger is once it knows the swipe, some points further on.
    let on_button = BACK_BUTTON.get().is_some_and(|button| {
        let button = button.dilate(px(12.));
        button.contains(&event.start_position)
    });
    let travel = event.progress * f32::from(window.viewport_size().width);
    let mut slip = SLIPS.get();
    let phase = slip.step(event.phase, travel, on_button);
    SLIPS.set(slip);
    phase
}
