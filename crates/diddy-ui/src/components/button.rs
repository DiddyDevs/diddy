use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, ClickEvent, ElementId, FontWeight, IntoElement, ParentElement, RenderImage, RenderOnce,
    Role, SharedString, Styled, Window, img, prelude::*, px,
};

use super::press::rounded_press_mark;
use super::{Spinner, focus, h_flex};
use crate::components::icon::Glyph;
use crate::theme::{ActiveTheme, fs};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    /// Filled with the brand color, for the main action of a view.
    Primary,
    /// Filled grey, for the alternative to the main action.
    Secondary,
    /// The brand's container colour with brand text (folds `fill="Soft"`),
    /// for a quieter companion of a primary button.
    Soft,
    /// No background until hovered.
    #[default]
    Ghost,
    Danger,
    /// Pale red with red text (folds critical `fill="Soft"`), for the
    /// drastic alternative next to a [`ButtonVariant::Danger`] one.
    DangerSoft,
    /// Pale green with green text (folds success `fill="Soft"`), for an
    /// action that goes somewhere already open, as "Open Old Room".
    SuccessSoft,
}

fn sheet_variant(variant: ButtonVariant) -> ButtonVariant {
    match variant {
        ButtonVariant::Ghost => ButtonVariant::Secondary,
        other => other,
    }
}

pub(super) type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    /// What a screen reader calls it, where the label alone does not say enough.
    spoken: Option<SharedString>,
    variant: ButtonVariant,
    loading: bool,
    disabled: bool,
    large: bool,
    tall: bool,
    pill: bool,
    sheet: bool,
    before: Option<Glyph>,
    /// A picture before the label, such as a sign-in provider's logo.
    before_image: Option<Arc<RenderImage>>,
    after: Option<Glyph>,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            spoken: None,
            variant: ButtonVariant::default(),
            loading: false,
            disabled: false,
            large: false,
            tall: false,
            pill: false,
            sheet: false,
            before: None,
            before_image: None,
            after: None,
            on_click: None,
        }
    }

    pub fn primary(mut self) -> Self {
        self.variant = ButtonVariant::Primary;
        self
    }

    pub fn secondary(mut self) -> Self {
        self.variant = ButtonVariant::Secondary;
        self
    }

    pub fn soft(mut self) -> Self {
        self.variant = ButtonVariant::Soft;
        self
    }

    /// 40 px high with the normal text size (folds' default button size).
    pub fn tall(mut self) -> Self {
        self.tall = true;
        self
    }

    /// 48 px high with larger text, as the buttons of the sign-in screens.
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    /// 40 px high pill, for the quiet buttons of a header.
    pub fn pill(mut self) -> Self {
        self.pill = true;
        self
    }

    /// The look of a button in a sheet or alert: a pill with more room
    /// around its label, and a grey fill where it would have none.
    pub(super) fn in_sheet(mut self) -> Self {
        self.pill = true;
        self.sheet = true;
        self.variant = sheet_variant(self.variant);
        self
    }

    /// An icon before the label, as the header buttons of the previous
    /// client have.
    pub fn before(mut self, glyph: Glyph) -> Self {
        self.before = Some(glyph);
        self
    }

    /// An icon after the label, such as the arrow of a drop-down.
    pub fn after(mut self, glyph: Glyph) -> Self {
        self.after = Some(glyph);
        self
    }

    /// A picture before the label, 18 px square.
    pub fn before_image(mut self, image: Arc<RenderImage>) -> Self {
        self.before_image = Some(image);
        self
    }

    pub fn ghost(mut self) -> Self {
        self.variant = ButtonVariant::Ghost;
        self
    }

    /// Red, for destructive actions.
    pub fn danger(mut self) -> Self {
        self.variant = ButtonVariant::Danger;
        self
    }

    /// Pale red, next to a [`Self::danger`] button.
    pub fn danger_soft(mut self) -> Self {
        self.variant = ButtonVariant::DangerSoft;
        self
    }

    pub fn success_soft(mut self) -> Self {
        self.variant = ButtonVariant::SuccessSoft;
        self
    }

    /// Names the button for a screen reader, in place of its label.
    pub fn spoken(mut self, name: impl Into<SharedString>) -> Self {
        self.spoken = Some(name.into());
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
        self.on_click = Some(Rc::new(handler));
        self
    }

    pub(super) fn variant(&self) -> ButtonVariant {
        self.variant
    }

    /// What a press does, unless the button is disabled or busy: for a
    /// dialog that presses it on Enter or Escape.
    pub(super) fn press_handler(&self) -> Option<ClickHandler> {
        self.on_click
            .clone()
            .filter(|_| !self.loading && !self.disabled)
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let inert = self.loading || self.disabled;
        let phone = theme.cell.is_some();
        let phone_sheet = self.sheet && phone;
        let (bg, hover, active, fg) = match self.variant {
            ButtonVariant::Primary => (
                theme.primary,
                theme.primary_hover,
                theme.primary_active,
                theme.primary_foreground,
            ),
            ButtonVariant::Secondary => (
                theme.secondary,
                theme.secondary_hover,
                theme.secondary_active,
                theme.foreground,
            ),
            ButtonVariant::Soft => (
                theme.primary_container,
                theme.primary_container.opacity(0.85),
                theme.primary_container.opacity(0.7),
                theme.primary_on_container,
            ),
            ButtonVariant::Ghost => (
                gpui::transparent_black(),
                theme.ghost_hover,
                theme.ghost_active,
                theme.foreground,
            ),
            ButtonVariant::Danger => (
                theme.danger,
                theme.danger.opacity(0.85),
                theme.danger.opacity(0.7),
                theme.danger_foreground,
            ),
            ButtonVariant::DangerSoft => (
                theme.critical_container,
                theme.critical_container.opacity(0.85),
                theme.critical_container.opacity(0.7),
                theme.critical_on_container,
            ),
            ButtonVariant::SuccessSoft => (
                theme.success_container,
                theme.success_container.opacity(0.85),
                theme.success_container.opacity(0.7),
                theme.success_on_container,
            ),
        };

        let emphasis = phone_sheet || self.large;
        let inset = px(if emphasis { 2. } else { 6. });
        let corner = px(if emphasis { 14. } else { 11. });
        h_flex()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.spoken.unwrap_or_else(|| self.label.clone()))
            .flex_none()
            .h(if self.pill || self.tall {
                fs(40.)
            } else if self.large {
                fs(48.)
            } else {
                fs(32.)
            })
            .when(phone, |el| {
                // A translated label may need two lines, especially at larger text sizes.
                el.max_w_full()
                    .h_auto()
                    .min_h(px(crate::phone_model::TOUCH_TARGET))
                    .py(px(if emphasis { 8. } else { 10. }))
                    .text_center()
            })
            .px(if self.large || self.sheet {
                px(16.)
            } else {
                px(12.)
            })
            .gap_2()
            .justify_center()
            .map(|el| {
                if self.pill {
                    el.rounded_full()
                } else {
                    el.rounded(crate::theme::radius::CONTROL)
                }
            })
            .when(!phone, |el| el.bg(bg))
            // The whole row receives taps. Only the inset surface is painted.
            .when(phone, |el| {
                el.relative().child(
                    gpui::div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(inset)
                        .bottom(inset)
                        .rounded(corner)
                        .bg(bg),
                )
            })
            .when(
                !phone && matches!(self.variant, ButtonVariant::Secondary),
                |el| el.border_1().border_color(theme.secondary_line),
            )
            .text_color(fg)
            .map(|el| {
                if phone {
                    el.text_size(fs(if emphasis { 14.5 } else { 13. }))
                        .line_height(fs(18.))
                } else if self.large {
                    el.text_size(fs(16.))
                } else {
                    el.text_sm()
                }
            })
            .font_weight(if phone && !emphasis {
                FontWeight::NORMAL
            } else {
                FontWeight::MEDIUM
            })
            .when(self.disabled, |el| el.opacity(0.5))
            .when(!inert, |el| {
                focus::control(el, theme)
                    .cursor_pointer()
                    .when(!phone, |el| {
                        el.hover(|el| el.bg(hover)).active(|el| el.bg(active))
                    })
            })
            .when(!inert && phone, |el| {
                el.child(
                    gpui::div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(inset)
                        .bottom(inset)
                        .child(rounded_press_mark(corner, theme.ghost_active)),
                )
            })
            .when(self.loading, |el| {
                el.child(Spinner::new().size(px(14.)).color(fg))
            })
            .when_some(self.before, |el, glyph| el.child(glyph))
            .when_some(self.before_image, |el, image| {
                el.child(img(image).size(px(18.)).flex_none())
            })
            .map(|el| {
                if phone {
                    el.child(gpui::div().min_w_0().child(self.label))
                } else {
                    el.child(self.label)
                }
            })
            .when_some(self.after, |el, glyph| el.child(glyph))
            .when_some(self.on_click.filter(|_| !inert), |el, handler| {
                el.on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    handler(event, window, cx)
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bare_buttons_get_a_fill_in_a_sheet() {
        assert_eq!(
            sheet_variant(ButtonVariant::Ghost),
            ButtonVariant::Secondary
        );
        for variant in [
            ButtonVariant::Primary,
            ButtonVariant::Secondary,
            ButtonVariant::Soft,
            ButtonVariant::Danger,
            ButtonVariant::DangerSoft,
            ButtonVariant::SuccessSoft,
        ] {
            assert_eq!(sheet_variant(variant), variant);
        }
    }
}
