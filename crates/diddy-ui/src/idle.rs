//! Feeds keyboard and mouse activity into [`AppState`] and polls for
//! inactivity, which publishes the user as idle until they return.
//!
//! The user is idle after [`IDLE_AFTER`] without input anywhere on the computer.
//! GPUI only sees its own windows, so that comes from [`diddy_idle`]: Windows, macOS, Linux/X11,
//! Linux/Wayland compositors with `ext-idle-notify-v1` and GNOME's idle monitor. Where there is no
//! such source only Diddy's own input counts, and working in another application for
//! [`IDLE_AFTER`] also reads as idle.
//!
//! Input to Diddy returns the user to online at once; input elsewhere is
//! noticed by the next poll ([`POLL_EVERY`]).

use std::time::Duration;

use diddy_idle::SystemIdle;
use gpui::prelude::*;
use gpui::{
    App, DispatchPhase, Entity, MouseDownEvent, MouseEvent, MouseMoveEvent, ScrollEvent, Window,
    canvas, div,
};

use crate::AppState;

/// Time without input after which the user counts as idle.
pub(crate) const IDLE_AFTER: Duration = Duration::from_secs(10 * 60);

/// Reading the system idle time costs a few microseconds (a round trip to the X
/// server at most), so this can be short: it is how long it takes to notice
/// that the user is back when they only used other applications.
const POLL_EVERY: Duration = Duration::from_secs(5);

/// Environment variable that shortens [`IDLE_AFTER`] to this many seconds, to
/// try the feature without waiting ten minutes. Read by debug builds only; the
/// release build ignores it.
const IDLE_AFTER_ENV: &str = "DIDDY_IDLE_AFTER_SECS";

/// The idle timeout: [`IDLE_AFTER`], or the test override in debug builds.
pub(crate) fn idle_after() -> Duration {
    if cfg!(debug_assertions)
        && let Some(secs) = std::env::var(IDLE_AFTER_ENV)
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|secs| *secs > 0)
    {
        return Duration::from_secs(secs);
    }
    IDLE_AFTER
}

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

    let system = SystemIdle::new(idle_after());
    cx.spawn(async move |cx| {
        // The first poll comes at once: a user who is away when Diddy starts
        // is idle from the first moment they are signed in.
        loop {
            let system_idle = system.as_ref().and_then(SystemIdle::is_idle);
            state.update(cx, |state, cx| state.poll_idle(system_idle, cx));
            cx.background_executor().timer(POLL_EVERY).await;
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
