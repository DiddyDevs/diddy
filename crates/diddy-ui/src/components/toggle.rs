use gpui::{
    App, ClickEvent, ElementId, IntoElement, ParentElement, RenderOnce, Styled, Window, div,
    prelude::*, px, rgb,
};

use crate::theme::ActiveTheme;

type ChangeHandler = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

/// An on/off switch. The handler receives the new state; the owner stores it.
#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    checked: bool,
    disabled: bool,
    on_change: Option<ChangeHandler>,
}

impl Toggle {
    pub fn new(id: &'static str, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            on_change: None,
        }
    }

    /// Dimmed and ignores clicks.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Toggle {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let checked = self.checked;
        let track = if checked {
            theme.primary
        } else {
            theme.input_border
        };
        let knob_left = if checked { px(18.) } else { px(2.) };

        let mut control = div()
            .id(self.id)
            .relative()
            .flex_none()
            .w(px(36.))
            .h(px(20.))
            .rounded_full()
            .bg(track)
            .map(|el| {
                if self.disabled {
                    el.opacity(0.5)
                } else {
                    el.cursor_pointer()
                }
            })
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(knob_left)
                    .size(px(16.))
                    .rounded_full()
                    .bg(rgb(0xffffff)),
            );
        if let Some(handler) = self.on_change.filter(|_| !self.disabled) {
            control = control.on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                handler(!checked, window, cx)
            });
        }
        control
    }
}
