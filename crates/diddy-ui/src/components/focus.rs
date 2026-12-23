//! Using Diddy without a mouse: Tab and Shift+Tab walk through the controls,
//! Enter and Space press the focused one (GPUI does that for every focusable
//! element with a click handler), and a ring shows where the focus is.

use gpui::{
    App, BoxShadow, Div, FocusHandle, InteractiveElement as _, KeyBinding, MouseButton, Stateful,
    Styled as _, Window, actions, point, px,
};

use crate::theme::Theme;

actions!(focus, [FocusNext, FocusPrev]);

/// How many controls a dialog looks through for its next one. Those behind
/// the dialog are still in the window's tab order and have to be passed.
const MOST_STEPS: usize = 2_000;

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrev, None),
    ]);
    // Reached when no dialog kept the key: it works with nothing focused too.
    cx.on_action(|_: &FocusNext, cx| move_focus(cx, |window, cx| window.focus_next(cx)));
    cx.on_action(|_: &FocusPrev, cx| move_focus(cx, |window, cx| window.focus_prev(cx)));
}

fn move_focus(cx: &mut App, step: impl FnOnce(&mut Window, &mut App) + 'static) {
    let Some(window) = cx.active_window() else {
        return;
    };
    // The window is being updated while the action runs.
    cx.defer(move |cx| {
        window.update(cx, |_, window, cx| step(window, cx)).ok();
    });
}

/// Takes `steps` until `inside` says the focus is where it may be, or gives
/// up after going around. Returns whether it got there.
fn step_until_inside(limit: usize, mut step: impl FnMut() -> bool) -> bool {
    (0..limit).any(|_| step())
}

/// Keeps Tab inside a dialog: `element` is its root, `focus` its own handle.
pub(super) fn trap(element: Stateful<Div>, focus: &FocusHandle) -> Stateful<Div> {
    let (next, prev) = (focus.clone(), focus.clone());
    element
        .on_action(move |_: &FocusNext, window, cx| {
            step_within(&next, window, cx, |window, cx| window.focus_next(cx));
        })
        .on_action(move |_: &FocusPrev, window, cx| {
            step_within(&prev, window, cx, |window, cx| window.focus_prev(cx));
        })
}

fn step_within(
    dialog: &FocusHandle,
    window: &mut Window,
    cx: &mut App,
    step: impl Fn(&mut Window, &mut App),
) {
    let found = step_until_inside(MOST_STEPS, || {
        step(window, cx);
        dialog.contains_focused(window, cx) && !dialog.is_focused(window)
    });
    if !found {
        // A dialog without controls.
        window.focus(dialog, cx);
    }
}

/// The ring around the focused control, drawn outside of it so that it does
/// not move anything.
pub fn ring(theme: &Theme) -> Vec<BoxShadow> {
    let line = |color, spread_radius| BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(spread_radius),
        inset: false,
    };
    vec![line(theme.primary, 4.), line(theme.background, 2.)]
}

/// Makes a hand-made control reachable with Tab and shows the ring while it
/// has the focus. A click leaves the focus where it is, so that the composer
/// keeps it when one presses a button next to it.
///
/// Add the click handler to the element as usual; Enter and Space call it.
pub fn control(element: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    let ring = ring(theme);
    element
        .tab_index(0)
        .focus_visible(move |el| el.shadow(ring))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_for_the_next_control_ends() {
        let mut steps = 0;
        assert!(step_until_inside(10, || {
            steps += 1;
            steps == 4
        }));
        assert_eq!(steps, 4);
        let mut steps = 0;
        assert!(!step_until_inside(10, || {
            steps += 1;
            false
        }));
        assert_eq!(steps, 10);
    }

    #[test]
    fn the_ring_stands_out_from_the_surface() {
        for theme in [Theme::light(None), Theme::dark(None)] {
            let ring = ring(&theme);
            assert_eq!(ring[0].color, theme.primary);
            // A gap in the colour of the surface, so that it also shows
            // around a button filled with the primary colour.
            assert_eq!(ring[1].color, theme.background);
            assert!(ring[0].spread_radius > ring[1].spread_radius);
        }
    }
}
