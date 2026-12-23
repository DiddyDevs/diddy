//! A small text bubble for `.tooltip(...)`.

use std::cell::Cell;
use std::time::Duration;

use gpui::{
    Anchor, AnyView, App, Bounds, Context, FontWeight, IntoElement, ParentElement, Pixels, Point,
    Render, SharedString, Styled, Window, anchored, div, point, prelude::*, px,
};

use super::motion::{self, From};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Gap between a tile and its tooltip (folds' default `offset={10}`).
const BESIDE_GAP: Pixels = px(10.);
const MAX_WIDTH: Pixels = px(280.);

thread_local! {
    /// Where the pointer was when something last opened over the window.
    static COVERED_AT: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
}

/// Call when a dialog or page opens over the window: the tooltip of the button
/// that opened it stays away until the pointer moves.
pub fn cover(window: &Window) {
    COVERED_AT.set(Some(window.mouse_position()));
}

pub struct Tooltip {
    text: SharedString,
    /// A longer explanation under the text, wrapped.
    detail: Option<SharedString>,
    /// Shown to the right of these bounds (window coordinates), vertically
    /// centred on them, instead of at the pointer.
    beside: Option<Bounds<Pixels>>,
}

impl Tooltip {
    /// How long the pointer rests on a space rail tile before its tooltip
    /// shows (folds `TooltipProvider delay={400}` of `SidebarItem.tsx`).
    pub const BESIDE_DELAY: Duration = Duration::from_millis(400);

    pub fn text(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
        let text = text.into();
        cx.new(|_| Self {
            text,
            detail: None,
            beside: None,
        })
        .into()
    }

    /// `title` with a sentence or two of explanation under it.
    pub fn explained(
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        cx: &mut App,
    ) -> AnyView {
        let (text, detail) = (title.into(), Some(detail.into()));
        cx.new(|_| Self {
            text,
            detail,
            beside: None,
        })
        .into()
    }

    /// The space rail's tooltip: to the right of `target`, centred on it,
    /// Give the element [`Self::BESIDE_DELAY`] as its `tooltip_show_delay`.
    pub fn beside(
        text: impl Into<SharedString>,
        target: Option<Bounds<Pixels>>,
        cx: &mut App,
    ) -> AnyView {
        let text = text.into();
        cx.new(|_| Self {
            text,
            detail: None,
            beside: target,
        })
        .into()
    }
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // Under an open menu a tooltip only covers what the menu says.
        if super::context_menu::any_open() || COVERED_AT.get() == Some(window.mouse_position()) {
            return div();
        }
        COVERED_AT.set(None);
        let bubble = div()
            .max_w(MAX_WIDTH)
            .px(px(10.))
            .py(px(6.))
            .rounded(radius::SMALL)
            .border_1()
            .border_color(theme.rim)
            .bg(theme.menu)
            .shadow(theme.shadow_1())
            .text_color(theme.foreground)
            .text_size(fs(font_size::CAPTION))
            .line_height(fs(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(self.text.clone())
            .children(self.detail.clone().map(|detail| {
                div()
                    .mt(px(2.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(theme.muted_foreground)
                    .child(detail)
            }));
        let bubble = motion::appear(bubble, "tooltip", motion::QUICK, From::Here);
        let Some(target) = self.beside else {
            return div().child(bubble);
        };
        // GPUI puts a tooltip at the pointer; this one takes no room there
        // and draws its bubble beside the tile instead.
        div().child(
            anchored()
                .attach(target, Anchor::RightCenter)
                .anchor(Anchor::LeftCenter)
                .offset(point(BESIDE_GAP, px(0.)))
                .child(bubble),
        )
    }
}
