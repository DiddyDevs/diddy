//! A small text bubble for `.tooltip(...)`.

use std::time::Duration;

use gpui::{
    Anchor, AnyView, App, Bounds, Context, FontWeight, IntoElement, ParentElement, Pixels, Render,
    SharedString, Styled, Window, anchored, div, point, prelude::*, px,
};

use crate::theme::{ActiveTheme as _, font_size};

/// Gap between a tile and its tooltip (folds' default `offset={10}`).
const BESIDE_GAP: Pixels = px(10.);
/// The previous client's `maxWidth: toRem(280)`.
const BESIDE_MAX_WIDTH: Pixels = px(280.);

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
    /// 13 px medium like folds `Text size="T300"` with `fontWeight: 500`.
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let Some(target) = self.beside else {
            return div()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.foreground)
                .text_sm()
                .when(self.detail.is_some(), |el| {
                    el.max_w(BESIDE_MAX_WIDTH).font_weight(FontWeight::SEMIBOLD)
                })
                .child(self.text.clone())
                .children(self.detail.clone().map(|detail| {
                    div()
                        .mt(px(2.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme.muted_foreground)
                        .child(detail)
                }));
        };
        // GPUI puts a tooltip at the pointer; this one takes no room there
        // and draws its bubble beside the tile instead.
        div().child(
            anchored()
                .attach(target, Anchor::RightCenter)
                .anchor(Anchor::LeftCenter)
                .offset(point(BESIDE_GAP, px(0.)))
                .child(
                    // Folds `Tooltip` (Surface, `R400`, 6 px by 12 px).
                    div()
                        .max_w(BESIDE_MAX_WIDTH)
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(theme.card_line)
                        .bg(theme.popover)
                        .shadow(vec![gpui::BoxShadow {
                            color: theme.shadow,
                            offset: point(px(0.), px(1.)),
                            blur_radius: px(12.),
                            spread_radius: px(-3.),
                            inset: false,
                        }])
                        .text_color(theme.foreground)
                        .text_size(px(font_size::BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .child(self.text.clone()),
                ),
        )
    }
}
