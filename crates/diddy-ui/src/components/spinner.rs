use std::time::Duration;

use gpui::{
    App, Hsla, IntoElement, Pixels, RenderOnce, Styled, TimedTransformation, Transformation,
    Window, px, svg,
};

use crate::assets::SPINNER;
use crate::theme::ActiveTheme;

/// Spins on the GPU without re-rendering the view each frame.
#[derive(IntoElement)]
pub struct Spinner {
    size: Pixels,
    color: Option<Hsla>,
}

impl Spinner {
    pub fn new() -> Self {
        Self {
            size: px(20.),
            color: None,
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// Defaults to the muted text color.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl Default for Spinner {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderOnce for Spinner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.color.unwrap_or(cx.theme().muted_foreground);
        svg()
            .path(SPINNER)
            .size(self.size)
            .flex_none()
            .text_color(color)
            .with_timed_transformation(TimedTransformation::rotation(
                Duration::from_millis(800),
                Transformation::default(),
            ))
    }
}
