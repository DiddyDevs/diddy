use std::rc::Rc;

use gpui::{
    App, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString, Window, div, prelude::*,
    px,
};

use super::{focus, h_flex};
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
        // Narrow ones share the room and cut their labels short.
        let phone = crate::state::on_phone(cx);
        let theme = cx.theme();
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
                    .map(|el| if phone { el.min_w_0() } else { el.flex_none() })
                    .items_center()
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
                                    handler(index, window, cx);
                                }
                            })
                    }
                    _ => option,
                }
            }))
    }
}
