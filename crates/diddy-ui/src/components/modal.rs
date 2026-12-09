//! A dialog centred over a dimmed backdrop.

use gpui::{
    AnyElement, App, ElementId, FontWeight, IntoElement, ParentElement, Pixels, RenderOnce,
    SharedString, Styled, Window, div, hsla, prelude::*, px,
};

use super::{h_flex, v_flex};
use crate::theme::ActiveTheme;

/// Fills its parent, which must be the positioned root of the window, so it
/// is meant to be the last child of the view that owns the dialog. The
/// backdrop swallows mouse input; closing is left to the footer buttons so a
/// stray click cannot dismiss a dialog that shows a one-time secret.
#[derive(IntoElement)]
pub struct Modal {
    id: ElementId,
    title: SharedString,
    width: Pixels,
    body: Vec<AnyElement>,
    footer: Vec<AnyElement>,
}

impl Modal {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            width: px(440.),
            body: Vec::new(),
            footer: Vec::new(),
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// Buttons, right-aligned below the body.
    pub fn footer(mut self, element: impl IntoElement) -> Self {
        self.footer.push(element.into_any_element());
        self
    }
}

impl ParentElement for Modal {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements);
    }
}

impl RenderOnce for Modal {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        div()
            .id(self.id)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., if theme.dark { 0.6 } else { 0.4 }))
            .occlude()
            .child(
                v_flex()
                    .w(self.width)
                    .max_w_full()
                    .max_h_full()
                    .p_5()
                    .gap_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.foreground)
                    .shadow_lg()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.title),
                    )
                    .child(v_flex().gap_3().text_sm().children(self.body))
                    .when(!self.footer.is_empty(), |el| {
                        el.child(h_flex().justify_end().gap_2().children(self.footer))
                    }),
            )
    }
}
