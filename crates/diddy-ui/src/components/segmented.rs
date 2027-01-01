use std::rc::Rc;

use gpui::{
    App, FontWeight, IntoElement, ParentElement, RenderOnce, Role, SharedString, Toggled, Window,
    div, prelude::*, px,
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
    /// What is chosen here, for a screen reader.
    label: Option<SharedString>,
    options: Vec<SharedString>,
    selected: usize,
    disabled: bool,
    on_select: Option<SelectHandler>,
}

impl SegmentedControl {
    pub fn new(id: &'static str, options: Vec<SharedString>, selected: usize) -> Self {
        Self {
            id,
            label: None,
            options,
            selected,
            disabled: false,
            on_select: None,
        }
    }

    /// Names the group for a screen reader: nothing of it is drawn.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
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
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let phone = crate::state::on_phone(cx);
        let theme = cx.theme();
        if phone
            && needs_lines(
                &self.options,
                f32::from(window.viewport_size().width),
                f32::from(crate::settings::get(cx).font_scale) / 100.,
            )
        {
            return self.one_per_line(cx).into_any_element();
        }
        let hover = theme.ghost_hover;
        let thumb = if theme.dark {
            theme.foreground.opacity(0.16)
        } else {
            theme.background
        };
        let count = self.options.len();
        h_flex()
            .id(self.id)
            .role(Role::RadioGroup)
            .when_some(self.label, |el, label| el.aria_label(label))
            .when(!phone, |el| el.flex_none())
            .when(phone, |el| el.w_full())
            .max_w_full()
            .min_w_0()
            .px(px(3.))
            .when(!phone, |el| el.py(px(3.)))
            .gap(px(2.))
            .when(!phone, |el| {
                el.rounded(radius::CONTROL)
                    .bg(theme.foreground.opacity(0.07))
            })
            .when(phone, |el| {
                el.relative().child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(5.))
                        .bottom(px(5.))
                        .rounded(px(11.))
                        .bg(theme.foreground.opacity(0.07)),
                )
            })
            .when(self.disabled, |el| el.opacity(0.5))
            .children(self.options.into_iter().enumerate().map(|(index, label)| {
                let selected = index == self.selected;
                let option = div()
                    .id((self.id, index))
                    .role(Role::RadioButton)
                    .aria_label(label.clone())
                    .aria_toggled(Toggled::from(selected))
                    // AccessKit counts from zero.
                    .aria_position_in_set(index)
                    .aria_size_of_set(count)
                    .h(fs(26.))
                    .when(phone, |el| el.min_h(px(TOUCH_TARGET)))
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
                    .text_size(fs(if phone { 12.5 } else { font_size::BODY }))
                    .font_weight(if phone && !selected {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(theme.foreground.opacity(if selected { 1. } else { 0.7 }))
                    .when(phone && selected, |el| {
                        el.relative().child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top(px(8.))
                                .bottom(px(8.))
                                .rounded(px(8.))
                                .bg(thumb),
                        )
                    })
                    .when(!phone && selected, |el| {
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
                            .when(!phone && !selected, |el| el.hover(move |el| el.bg(hover)))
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
fn needs_lines(options: &[SharedString], width: f32, scale: f32) -> bool {
    // At most two 16pt margins on either side. Each option has its own padding.
    let room = width - 64. - 6.;
    let needed: f32 = options
        .iter()
        .map(|label| {
            let text = label.chars().count() as f32 * 8. * scale;
            (text + 18.).max(TOUCH_TARGET)
        })
        .sum();
    needed > room
}

impl SegmentedControl {
    /// Long options one below the other, the chosen one with a check mark.
    fn one_per_line(self, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let enabled = !self.disabled;
        let count = self.options.len();
        v_flex()
            .id(self.id)
            .role(Role::RadioGroup)
            .when_some(self.label, |el, label| el.aria_label(label))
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
                    .role(Role::RadioButton)
                    .aria_label(label.clone())
                    .aria_toggled(Toggled::from(selected))
                    .aria_position_in_set(index)
                    .aria_size_of_set(count)
                    .relative()
                    .min_h(px(TOUCH_TARGET))
                    .px(px(12.))
                    .py(px(6.))
                    .gap(px(8.))
                    .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                    .text_size(fs(14.))
                    .line_height(fs(18.))
                    .child(div().flex_1().min_w_0().child(label))
                    .children(selected.then(|| icon(Icon::Check, px(18.)).color(theme.primary)))
                    .when_some(handler, |el, handler| {
                        focus::control(el, &theme)
                            .cursor_pointer()
                            .child(press_mark(&theme))
                            .on_click(move |_, window, cx| {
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
    fn large_type_and_small_screens_move_the_same_options_into_rows() {
        let options = ["First choice".into(), "Second choice".into()];
        assert!(!needs_lines(&options, 390., 1.));
        assert!(needs_lines(&options, 390., 1.5));
        assert!(needs_lines(&options, 300., 1.));
    }

    #[test]
    fn long_german_options_get_a_line_each_on_a_phone() {
        let options = |labels: &[&'static str]| -> Vec<SharedString> {
            labels.iter().map(|label| (*label).into()).collect()
        };
        let needs_lines = |options: &[SharedString]| needs_lines(options, 390., 1.);
        assert!(!needs_lines(&options(&["Ton", "Lautlos", "Aus"])));
        assert!(!needs_lines(&options(&["Alle", "Hervorgehoben"])));
        assert!(needs_lines(&options(&[
            "Vollständiger Text",
            "Absender und Raum",
            "Neue Nachricht"
        ])));
    }
}
