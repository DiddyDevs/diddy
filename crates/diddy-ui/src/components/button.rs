use gpui::{
    App, ClickEvent, ElementId, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, Window, prelude::*, px,
};

use super::{Spinner, h_flex};
use crate::theme::ActiveTheme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    /// Filled with the brand color, for the main action of a view.
    Primary,
    /// No background until hovered.
    #[default]
    Ghost,
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    variant: ButtonVariant,
    loading: bool,
    disabled: bool,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            variant: ButtonVariant::default(),
            loading: false,
            disabled: false,
            on_click: None,
        }
    }

    pub fn primary(mut self) -> Self {
        self.variant = ButtonVariant::Primary;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.variant = ButtonVariant::Ghost;
        self
    }

    /// Shows a spinner and ignores clicks.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let inert = self.loading || self.disabled;
        let (bg, hover, active, fg) = match self.variant {
            ButtonVariant::Primary => (
                theme.primary,
                theme.primary_hover,
                theme.primary_active,
                theme.primary_foreground,
            ),
            ButtonVariant::Ghost => (
                gpui::transparent_black(),
                theme.ghost_hover,
                theme.ghost_active,
                theme.foreground,
            ),
        };

        h_flex()
            .id(self.id)
            .h(px(32.))
            .px_3()
            .gap_2()
            .justify_center()
            .rounded_md()
            .bg(bg)
            .text_color(fg)
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .when(self.disabled, |el| el.opacity(0.5))
            .when(!inert, |el| {
                el.cursor_pointer()
                    .hover(|el| el.bg(hover))
                    .active(|el| el.bg(active))
            })
            .when(self.loading, |el| {
                el.child(Spinner::new().size(px(14.)).color(fg))
            })
            .child(self.label)
            .when_some(self.on_click.filter(|_| !inert), |el, handler| {
                el.on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    handler(event, window, cx)
                })
            })
    }
}
