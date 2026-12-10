use std::rc::Rc;

use gpui::{App, IntoElement, ParentElement, RenderOnce, SharedString, Window, prelude::*};

use super::{Button, h_flex};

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
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut row = h_flex().gap_1();
        for (index, label) in self.options.into_iter().enumerate() {
            let selected = index == self.selected;
            let button = Button::new((self.id, index), label);
            let button = if selected {
                button.primary()
            } else {
                button.ghost()
            };
            let button = button.disabled(self.disabled);
            let button = match &self.on_select {
                Some(handler) if !selected => {
                    let handler = handler.clone();
                    button.on_click(move |_, window, cx| handler(index, window, cx))
                }
                _ => button,
            };
            row = row.child(button);
        }
        row
    }
}
