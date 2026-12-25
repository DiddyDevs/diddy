//! Dragging with a finger what a mouse drags. A finger that moves scrolls, and moves no mouse,
//! unless its drag is taken when it comes down.

use std::cell::RefCell;

use gpui::{
    App, Bounds, DispatchPhase, Pixels, Point, SharedString, TouchDragEvent, TouchPhase, Window,
};

thread_local! {
    /// What the finger holds on to. There is only one at a time.
    static HELD: RefCell<Option<SharedString>> = const { RefCell::new(None) };
}

/// Whether a step of the finger is for `key`. Only one that starts `inside` takes hold, and it
/// keeps it wherever it goes until it is lifted.
fn is_held(
    held: &mut Option<SharedString>,
    key: &SharedString,
    phase: TouchPhase,
    inside: bool,
) -> bool {
    if phase == TouchPhase::Started && inside {
        *held = Some(key.clone());
    }
    let ours = held.as_ref() == Some(key);
    let lifted = matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
    // A finger that starts elsewhere has let go of this, whatever was heard of the last one.
    let elsewhere = phase == TouchPhase::Started && !inside;
    if ours && (lifted || elsewhere) {
        *held = None;
    }
    ours && !elsewhere
}

/// Tells `step` of every step of a finger that came down in `bounds`. To be called while
/// painting; `key` says from frame to frame what is dragged.
pub fn follow_finger(
    key: impl Into<SharedString>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    step: impl Fn(TouchPhase, Point<Pixels>, &mut Window, &mut App) + 'static,
) {
    let key = key.into();
    window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let inside = bounds.contains(&event.position);
        let ours = HELD.with_borrow_mut(|held| is_held(held, &key, event.phase, inside));
        if !ours {
            return;
        }
        if event.phase == TouchPhase::Started {
            // Taken: neither the page nor the way back follows this finger.
            window.prevent_default();
            cx.stop_propagation();
        }
        step(event.phase, event.position, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finger_holds_what_it_came_down_on_until_it_is_lifted() {
        let (a, b) = (SharedString::from("a"), SharedString::from("b"));
        let mut held = None;
        assert!(!is_held(&mut held, &a, TouchPhase::Moved, true));
        assert!(is_held(&mut held, &a, TouchPhase::Started, true));
        assert!(!is_held(&mut held, &b, TouchPhase::Moved, true));
        assert!(is_held(&mut held, &a, TouchPhase::Moved, false));
        assert!(is_held(&mut held, &a, TouchPhase::Ended, false));
        assert!(!is_held(&mut held, &a, TouchPhase::Moved, true));
    }

    #[test]
    fn a_finger_that_comes_down_elsewhere_lets_go_of_a_forgotten_drag() {
        let a = SharedString::from("a");
        let mut held = Some(a.clone());
        assert!(!is_held(&mut held, &a, TouchPhase::Started, false));
        assert_eq!(held, None);
    }
}
