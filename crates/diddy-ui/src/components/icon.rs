use gpui::{App, Hsla, IntoElement, Pixels, RenderOnce, Styled, Window, px, svg};

use crate::icons::Icon;

/// An icon of the previous client's set. Drawn in its own colour if one was
/// given with [`Glyph::color`], otherwise in the text colour of the
/// surrounding element (GPUI's `svg` does not inherit it by itself).
#[derive(IntoElement)]
pub struct Glyph {
    icon: Icon,
    size: Pixels,
    color: Option<Hsla>,
    filled: bool,
}

impl Glyph {
    /// The filled variant, for active states.
    pub fn filled(mut self, filled: bool) -> Self {
        self.filled = filled;
        self
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl RenderOnce for Glyph {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let color = self.color.unwrap_or(window.text_style().color);
        svg()
            .path(if self.filled {
                self.icon.path_filled()
            } else {
                self.icon.path()
            })
            .size(self.size)
            .flex_none()
            .text_color(color)
    }
}

pub fn icon(icon: Icon, size: Pixels) -> Glyph {
    Glyph {
        icon,
        size,
        color: None,
        filled: false,
    }
}

/// The common 20 px size (folds `size="400"`).
pub fn icon_20(i: Icon) -> Glyph {
    icon(i, px(20.))
}
