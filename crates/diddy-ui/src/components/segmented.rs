use std::rc::Rc;

use gpui::{
    App, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString, Window, div, prelude::*,
    px,
};

use super::press::press_mark;
use super::{focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_model::TOUCH_TARGET;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>;

/// A row of options of which one is selected. Options are indices into the
/// list passed in, so callers map them to their own values.
#[derive(IntoElement)]
pub struct SegmentedControl {
    id: &'static str,
    options: Vec<SharedString>,
    selected: usize,
    disabled: bool,
    on_select: Option<SelectHandler>,
}

impl SegmentedControl {
    pub fn new(id: &'static str, options: Vec<SharedString>, selected: usize) -> Self {
        Self {
            id,
            options,
            selected,
            disabled: false,
            on_select: None,
        }
    }

    /// Shows the choice without allowing another one.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for SegmentedControl {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let phone = crate::state::on_phone(cx);
        let theme = cx.theme();
        if phone && needs_lines(&self.options) {
            return self.one_per_line(cx).into_any_element();
        }
        let hover = theme.ghost_hover;
        let thumb = if theme.dark {
            theme.foreground.opacity(0.16)
        } else {
            theme.background
        };
        h_flex()
            .when(!phone, |el| el.flex_none())
            .max_w_full()
            .min_w_0()
            .p(px(3.))
            .gap(px(2.))
            .rounded(radius::CONTROL)
            .bg(theme.foreground.opacity(0.07))
            .when(self.disabled, |el| el.opacity(0.5))
            .children(self.options.into_iter().enumerate().map(|(index, label)| {
                let selected = index == self.selected;
                let option = div()
                    .id((self.id, index))
                    .h(fs(26.))
                    .px(px(if phone { 8. } else { 12. }))
                    .flex()
                    // Narrow ones share the room.
                    .map(|el| {
                        if phone {
                            el.flex_auto().min_w_0()
                        } else {
                            el.flex_none()
                        }
                    })
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .text_size(fs(font_size::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground.opacity(if selected { 1. } else { 0.7 }))
                    .when(selected, |el| {
                        el.bg(thumb).shadow(vec![gpui::BoxShadow {
                            color: gpui::black().opacity(0.16),
                            offset: gpui::point(px(0.), px(1.)),
                            blur_radius: px(2.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                    })
                    .child(div().min_w_0().truncate().child(label));
                match &self.on_select {
                    Some(handler) if !self.disabled => {
                        let handler = handler.clone();
                        focus::control(option, theme)
                            .cursor_pointer()
                            .when(!selected, |el| el.hover(move |el| el.bg(hover)))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if !selected {
                                    haptic(Haptic::Selection, cx);
                                    handler(index, window, cx);
                                }
                            })
                    }
                    _ => option,
                }
            }))
            .into_any_element()
    }
}

/// Whether the options are too long to stand side by side on a phone.
fn needs_lines(options: &[SharedString]) -> bool {
    const FITS: usize = 32;
    let letters: usize = options.iter().map(|label| label.chars().count() + 3).sum();
    letters > FITS
}

impl SegmentedControl {
    /// Long options one below the other, the chosen one with a check mark.
    fn one_per_line(self, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let enabled = !self.disabled;
        v_flex()
            .w_full()
            .rounded(radius::CONTROL)
            .overflow_hidden()
            .bg(theme.foreground.opacity(0.05))
            .when(self.disabled, |el| el.opacity(0.5))
            .children(self.options.into_iter().enumerate().map(|(index, label)| {
                let selected = index == self.selected;
                let handler = self.on_select.clone().filter(|_| enabled);
                h_flex()
                    .id((self.id, index))
                    .relative()
                    .min_h(px(TOUCH_TARGET))
                    .px(px(12.))
                    .py(px(6.))
                    .gap(px(8.))
                    .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                    .text_size(fs(15.))
                    .line_height(fs(20.))
                    .child(div().flex_1().min_w_0().child(label))
                    .children(selected.then(|| icon(Icon::Check, px(18.)).color(theme.primary)))
                    .when_some(handler, |el, handler| {
                        el.child(press_mark(&theme)).on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if !selected {
                                haptic(Haptic::Selection, cx);
                                handler(index, window, cx);
                            }
                        })
                    })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_german_options_get_a_line_each_on_a_phone() {
        let options = |labels: &[&'static str]| -> Vec<SharedString> {
            labels.iter().map(|label| (*label).into()).collect()
        };
        assert!(!needs_lines(&options(&["Ton", "Lautlos", "Aus"])));
        assert!(!needs_lines(&options(&["Alle", "Hervorgehoben"])));
        assert!(needs_lines(&options(&[
            "Vollständiger Text",
            "Absender und Raum",
            "Neue Nachricht"
        ])));
    }
}
