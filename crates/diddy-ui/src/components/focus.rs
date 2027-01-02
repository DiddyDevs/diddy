//! Using Diddy without a mouse: Tab and Shift+Tab walk through the controls,
//! Enter and Space press the focused one (GPUI does that for every focusable
//! element with a click handler), and a ring shows where the focus is.

use gpui::{
    App, BoxShadow, Div, FocusHandle, InteractiveElement as _, KeyBinding, Keystroke, MouseButton,
    Stateful, Styled as _, Window, actions, point, px,
};

use crate::theme::Theme;

actions!(focus, [FocusNext, FocusPrev]);

/// How many controls a dialog looks through for its next one. Those behind
/// the dialog are still in the window's tab order and have to be passed.
const MOST_STEPS: usize = 2_000;

/// The key context of a dialog that keeps Tab to itself ([`trap`]).
const DIALOG_CONTEXT: &str = "Dialog";

pub(super) fn init(cx: &mut App) {
    for context in [super::text_input::CONTEXT, DIALOG_CONTEXT] {
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, Some(context)),
            KeyBinding::new("shift-tab", FocusPrev, Some(context)),
        ]);
    }
    // Everywhere else Tab is only taken when nothing else wanted it: views
    // that record or use it as a key of their own come first.
    cx.observe_keystrokes(|event, window, cx| {
        if event.action.is_some() || crate::push_to_talk::uses_key(&event.keystroke.key, cx) {
            return;
        }
        match tab_direction(&event.keystroke) {
            Some(true) => window.focus_next(cx),
            Some(false) => window.focus_prev(cx),
            None => {}
        }
    })
    .detach();
}

/// Whether the key moves the focus forwards or backwards, if it does.
pub(super) fn tab_direction(keystroke: &Keystroke) -> Option<bool> {
    let modifiers = keystroke.modifiers;
    let others = modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;
    (keystroke.key == "tab" && !others).then_some(!modifiers.shift)
}

/// Puts the cursor into a field nobody asked for, because one usually types there next. Not on a
/// phone: there it would bring the keyboard over half the screen.
pub fn offer(field: &FocusHandle, window: &mut Window, cx: &mut App) {
    if !crate::state::on_phone(cx) {
        window.focus(field, cx);
    }
}

/// Whether the keyboard is in a dialog.
pub fn in_dialog(window: &Window) -> bool {
    window
        .context_stack()
        .iter()
        .any(|context| context.contains(DIALOG_CONTEXT))
}

/// Tab in a text field: the dialog around it decides where the focus goes,
/// or it goes to the next control of the window.
pub(super) fn leave_field(forward: bool, window: &mut Window, cx: &mut App) {
    if in_dialog(window) {
        cx.propagate();
    } else if forward {
        window.focus_next(cx);
    } else {
        window.focus_prev(cx);
    }
}

/// Takes `steps` until `inside` says the focus is where it may be, or gives
/// up after going around. Returns whether it got there.
fn step_until_inside(limit: usize, mut step: impl FnMut() -> bool) -> bool {
    (0..limit).any(|_| step())
}

/// Keeps Tab inside a dialog: `element` is its root, `focus` its own handle.
pub fn trap(element: Stateful<Div>, focus: &FocusHandle) -> Stateful<Div> {
    let (next, prev) = (focus.clone(), focus.clone());
    element
        .key_context(DIALOG_CONTEXT)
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

/// The ring of the row the keyboard is on, inside of it because a list
/// cuts off what is outside and paints the next row over it.
pub fn inner_ring(theme: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: theme.primary,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: true,
    }]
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
    fn only_plain_tab_moves_the_focus() {
        let direction = |key: &'static str| tab_direction(&Keystroke::parse(key).unwrap());
        assert_eq!(direction("tab"), Some(true));
        assert_eq!(direction("shift-tab"), Some(false));
        assert_eq!(direction("ctrl-tab"), None);
        assert_eq!(direction("alt-tab"), None);
        assert_eq!(direction("a"), None);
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
