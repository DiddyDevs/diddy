//! Feeds keyboard and mouse activity into [`AppState`] and polls for
//! inactivity, which publishes the user as idle until they return.
//!
//! Only input that reaches Diddy counts: GPUI has no system-wide idle time, so
//! working in another application for [`IDLE_AFTER`] also reads as idle.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, DispatchPhase, Entity, MouseDownEvent, MouseEvent, MouseMoveEvent, ScrollEvent, Window,
    canvas, div,
};

use crate::AppState;

/// Time without input after which the user counts as idle.
pub(crate) const IDLE_AFTER: Duration = Duration::from_secs(10 * 60);

const POLL_EVERY: Duration = Duration::from_secs(30);

/// Watches the keyboard and starts the poll timer. Both live as long as the
/// app, so the user also goes idle while the window is closed to the tray.
pub(crate) fn init(cx: &mut App) {
    let state = AppState::global(cx);
    // An interceptor sees every keystroke, also those a text field consumes.
    let keyboard_state = state.clone();
    cx.intercept_keystrokes(move |_, _, cx| {
        keyboard_state.update(cx, |state, cx| state.record_input(cx));
    })
    .detach();

    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL_EVERY).await;
            state.update(cx, |state, cx| state.poll_idle(cx));
        }
    })
    .detach();
}

/// An invisible element that records mouse activity anywhere in the window.
///
/// Element handlers such as `on_mouse_move` stay silent under modals and menus
/// that occlude them, so this listens on the window in the capture phase.
pub(crate) fn mouse_activity(state: Entity<AppState>) -> impl IntoElement {
    div().absolute().child(canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            record_on::<MouseMoveEvent>(state.clone(), window);
            record_on::<MouseDownEvent>(state.clone(), window);
            record_on::<ScrollEvent>(state, window);
        },
    ))
}

fn record_on<E: MouseEvent>(state: Entity<AppState>, window: &mut Window) {
    window.on_mouse_event(move |_: &E, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            state.update(cx, |state, cx| state.record_input(cx));
        }
    });
}
