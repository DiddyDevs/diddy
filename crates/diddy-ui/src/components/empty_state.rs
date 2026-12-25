use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Div, FontWeight, IntoElement,
    ParentElement as _, Pixels, RenderOnce, SharedString, Window, div, prelude::*,
    pulsating_between, px,
};

use super::{h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// What a page or panel shows when there is nothing in it: an icon, what is
/// (not) here, what to do about it, and the buttons that do it.
#[derive(IntoElement)]
pub struct EmptyState {
    glyph: Icon,
    title: SharedString,
    text: Option<SharedString>,
    actions: Vec<AnyElement>,
    compact: bool,
}

impl EmptyState {
    pub fn new(glyph: Icon, title: impl Into<SharedString>) -> Self {
        Self {
            glyph,
            title: title.into(),
            text: None,
            actions: Vec::new(),
            compact: false,
        }
    }

    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn action(mut self, button: impl IntoElement) -> Self {
        self.actions.push(button.into_any_element());
        self
    }

    /// For a side panel or a popover instead of a page.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let (tile, glyph, title, space) = if self.compact {
            (44., 22., font_size::CALLOUT, 24.)
        } else {
            (64., 30., font_size::HEADLINE + 3., 48.)
        };
        v_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .py(px(space))
            .px(px(16.))
            .child(
                div()
                    .size(px(tile))
                    .mb(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(radius::CARD)
                    .bg(theme.primary.opacity(0.14))
                    .child(
                        icon(self.glyph, px(glyph))
                            .filled(true)
                            .color(theme.primary),
                    ),
            )
            .child(
                div()
                    .text_size(fs(title))
                    .line_height(fs(title * 1.35))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_center()
                    .child(self.title),
            )
            .children(self.text.map(|text| {
                div()
                    .max_w(px(380.))
                    .text_size(fs(font_size::BODY))
                    .line_height(fs(19.))
                    .text_color(theme.muted_foreground)
                    .text_center()
                    .child(text)
            }))
            .when(!self.actions.is_empty(), |el| {
                el.child(
                    h_flex()
                        .mt(px(12.))
                        .gap(px(8.))
                        .flex_wrap()
                        .justify_center()
                        .children(self.actions),
                )
            })
    }
}

/// A key as it is drawn on a keyboard, for shortcuts in menus and hints. Nothing on a phone.
pub fn kbd(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(fs(18.))
        .px(px(5.))
        .rounded(px(5.))
        .bg(theme.foreground.opacity(0.08))
        .text_size(fs(font_size::CAPTION2))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground.opacity(0.7))
        .when(theme.cell.is_some(), |el| el.hidden())
        .child(label.into())
}

/// One breath of a [`skeleton`].
const BREATH: Duration = Duration::from_millis(1600);

/// A [`skeleton`] in the place of a round picture.
pub fn skeleton_circle(size: Pixels, theme: &Theme) -> AnyElement {
    div()
        .flex_none()
        .size(size)
        .rounded_full()
        .bg(theme.foreground.opacity(0.10))
        .with_animation(
            "skeleton",
            Animation::new(BREATH)
                .repeat_synced()
                .with_max_fps(15.)
                .with_easing(pulsating_between(0.45, 1.)),
            |el, strength| el.opacity(strength),
        )
        .into_any_element()
}

/// A grey bar in the place of something that is still loading. All of them
/// breathe together, and 15 times a second is enough to look smooth.
pub fn skeleton(width: Pixels, height: Pixels, theme: &Theme) -> AnyElement {
    div()
        .flex_none()
        .w(width)
        .h(height)
        .rounded(height.min(px(16.)) / 2.)
        .bg(theme.foreground.opacity(0.10))
        .with_animation(
            "skeleton",
            Animation::new(BREATH)
                .repeat_synced()
                .with_max_fps(15.)
                .with_easing(pulsating_between(0.45, 1.)),
            |el, strength| el.opacity(strength),
        )
        .into_any_element()
}
