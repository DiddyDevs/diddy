use gpui::prelude::*;
use gpui::{App, Div, Entity, Focusable as _, Hsla, IntoElement, RenderOnce, Window};

use super::TextInput;
use crate::theme::{ActiveTheme as _, Theme};

/// The border of a field frame: the ring colour while it has the focus.
pub fn frame_border(theme: &Theme, focused: bool) -> Hsla {
    if focused {
        theme.ring
    } else {
        theme.input_border
    }
}

/// A row around `input` whose border shows whether the field has the focus.
/// `row` is the styled row with the input (and anything next to it) inside.
#[derive(IntoElement)]
pub struct FieldFrame {
    input: Entity<TextInput>,
    row: Div,
    invalid: bool,
}

impl FieldFrame {
    pub fn new(input: Entity<TextInput>, row: Div) -> Self {
        Self {
            input,
            row,
            invalid: false,
        }
    }

    /// What is in the field is wrong: the border turns red.
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }
}

impl RenderOnce for FieldFrame {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focused = self.input.focus_handle(cx).contains_focused(window, cx);
        self.row.border_1().border_color(if self.invalid {
            cx.theme().danger
        } else {
            frame_border(cx.theme(), focused)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_focused_field_wears_the_ring() {
        for theme in [Theme::light(None), Theme::dark(None)] {
            assert_eq!(frame_border(&theme, true), theme.ring);
            assert_eq!(frame_border(&theme, false), theme.input_border);
            assert_ne!(theme.ring, theme.input_border);
        }
    }
}
