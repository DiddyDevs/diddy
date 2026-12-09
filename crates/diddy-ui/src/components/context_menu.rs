//! A right-click menu floating above everything else.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, IntoElement, ParentElement, Pixels, Point, RenderOnce, SharedString, Styled,
    Window, anchored, deferred, div, prelude::*, px,
};

use super::{h_flex, v_flex};
use crate::theme::ActiveTheme;

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

enum Entry {
    Item {
        label: SharedString,
        shortcut: Option<SharedString>,
        disabled: bool,
        handler: Handler,
    },
    Separator,
}

/// Rendered by its owner while open; closes itself through `on_dismiss` after
/// a click on an item or anywhere outside it.
#[derive(IntoElement)]
pub struct ContextMenu {
    position: Point<Pixels>,
    entries: Vec<Entry>,
    on_dismiss: Dismiss,
}

impl ContextMenu {
    /// `position` is in window coordinates, usually the mouse-down position.
    pub fn new(
        position: Point<Pixels>,
        on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            position,
            entries: Vec::new(),
            on_dismiss: Rc::new(on_dismiss),
        }
    }

    pub fn item(
        mut self,
        label: impl Into<SharedString>,
        shortcut: Option<SharedString>,
        disabled: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.entries.push(Entry::Item {
            label: label.into(),
            shortcut,
            disabled,
            handler: Rc::new(handler),
        });
        self
    }

    pub fn separator(mut self) -> Self {
        self.entries.push(Entry::Separator);
        self
    }
}

impl RenderOnce for ContextMenu {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let dismiss = self.on_dismiss.clone();
        let entries = self
            .entries
            .into_iter()
            .enumerate()
            .map(|(ix, entry)| match entry {
                Entry::Separator => div().my_1().h(px(1.)).bg(theme.border).into_any_element(),
                Entry::Item {
                    label,
                    shortcut,
                    disabled,
                    handler,
                } => {
                    let dismiss = self.on_dismiss.clone();
                    h_flex()
                        .id(("context-menu-item", ix))
                        .gap_4()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .when(disabled, |el| {
                            el.text_color(theme.muted_foreground).opacity(0.6)
                        })
                        .when(!disabled, |el| {
                            el.cursor_pointer()
                                .hover(|el| el.bg(theme.list_hover))
                                .active(|el| el.bg(theme.list_active))
                                .on_click(move |event, window, cx| {
                                    cx.stop_propagation();
                                    handler(event, window, cx);
                                    dismiss(window, cx);
                                })
                        })
                        .child(div().flex_1().child(label))
                        .children(
                            shortcut
                                .map(|keys| div().text_color(theme.muted_foreground).child(keys)),
                        )
                        .into_any_element()
                }
            });

        deferred(
            anchored()
                .position(self.position)
                .snap_to_window_with_margin(px(8.))
                .child(
                    v_flex()
                        .id("context-menu")
                        .occlude()
                        .min_w(px(200.))
                        .p_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_color(theme.foreground)
                        .text_sm()
                        .shadow_lg()
                        .on_mouse_down_out(move |_, window, cx| dismiss(window, cx))
                        .children(entries),
                ),
        )
        .with_priority(1)
    }
}
