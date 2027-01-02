//! What a setting is: its title, what it does, its value and how it changes. The pages of a
//! computer draw it with the explanation beside its control, a phone as a row of a card
//! ([`super::cells`]), with the explanation under the card where one is needed.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, ClickEvent, Context, ElementId, SharedString, Window, div, px};

use super::cells::{Cell, End, Press};
use super::kit::{self, Tone};
use super::layout::{Screen, Setting};
use super::{SettingsView, kit::error_line};
use crate::components::Toggle;
use crate::phone_model::TOUCH_TARGET;
use crate::theme::ActiveTheme as _;

type Change<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

pub struct Row {
    pub title: SharedString,
    pub note: Option<SharedString>,
    /// The note is a fact, such as an address, so a phone shows it in the row.
    pub fact: bool,
    pub control: Control,
    pub error: Option<SharedString>,
    /// What a tap on the row of a phone does, where the title only names a thing.
    action: Option<SharedString>,
}

/// How the options of a choice look on a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Segments,
    Menu,
}

pub enum Control {
    /// Only a fact.
    Nothing,
    Switch {
        id: ElementId,
        on: bool,
        /// Something else decides it.
        fixed: bool,
        change: Change<bool>,
    },
    Choice(Choice),
    /// Does something at once, or asks first.
    Button {
        id: ElementId,
        label: SharedString,
        tone: Tone,
        busy: bool,
        /// A phone shows where it leads instead of what it does.
        leads: bool,
        press: Press,
    },
    /// Drawn for each layout by whoever made the row.
    Own(AnyElement),
}

#[derive(Clone)]
pub struct Choice {
    pub id: &'static str,
    pub options: Vec<SharedString>,
    /// `None` while none of the options is set.
    pub selected: Option<usize>,
    pub look: Look,
    pub change: Change<usize>,
}

impl Row {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            note: None,
            fact: false,
            control: Control::Nothing,
            error: None,
            action: None,
        }
    }

    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn fact(mut self, fact: Option<SharedString>) -> Self {
        self.note = fact;
        self.fact = true;
        self
    }

    pub fn error(mut self, error: Option<SharedString>) -> Self {
        self.error = error;
        self
    }

    pub fn switch(
        self,
        id: impl Into<ElementId>,
        on: bool,
        change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.switch_unless(false, id, on, change)
    }

    pub fn switch_unless(
        mut self,
        fixed: bool,
        id: impl Into<ElementId>,
        on: bool,
        change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.control = Control::Switch {
            id: id.into(),
            on,
            fixed,
            change: Rc::new(change),
        };
        self
    }

    pub fn choice(
        mut self,
        id: &'static str,
        look: Look,
        options: impl IntoIterator<Item = impl Into<SharedString>>,
        selected: Option<usize>,
        change: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.control = Control::Choice(Choice {
            id,
            options: options.into_iter().map(Into::into).collect(),
            selected,
            look,
            change: Rc::new(change),
        });
        self
    }

    pub fn button(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        tone: Tone,
        press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.control = Control::Button {
            id: id.into(),
            label: label.into(),
            tone,
            busy: false,
            leads: false,
            press: Rc::new(press),
        };
        self
    }

    pub fn action(mut self, action: impl Into<SharedString>) -> Self {
        self.action = Some(action.into());
        self
    }

    /// The button is at work and cannot be pressed.
    pub fn busy(mut self, now: bool) -> Self {
        if let Control::Button { busy, .. } = &mut self.control {
            *busy = now;
        }
        self
    }

    /// The button opens something.
    pub fn leads(mut self) -> Self {
        if let Control::Button { leads, .. } = &mut self.control {
            *leads = true;
        }
        self
    }

    pub fn own(mut self, control: impl IntoElement) -> Self {
        self.control = Control::Own(control.into_any_element());
        self
    }

    /// The row on a page of a computer, and its error under it.
    pub fn on_desktop(self, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        let after = match self.control {
            Control::Nothing => None,
            Control::Switch {
                id,
                on,
                fixed,
                change,
            } => {
                let toggle = Toggle::new(id, self.title.clone(), on)
                    .disabled(fixed)
                    .on_change(move |on, window, cx| change(on, window, cx));
                Some(match self.note.clone() {
                    Some(note) => toggle.description(note).into_any_element(),
                    None => toggle.into_any_element(),
                })
            }
            Control::Choice(choice) => {
                let change = choice.change;
                let change = move |index: usize, window: &mut Window, cx: &mut App| {
                    change(index, window, cx)
                };
                Some(match choice.look {
                    Look::Segments => {
                        let options: Vec<_> = choice.options.iter().map(AsRef::as_ref).collect();
                        let selected = choice.selected.unwrap_or(usize::MAX);
                        kit::segmented(choice.id, self.title.clone(), &options, selected, change)
                    }
                    Look::Menu => {
                        let selected = choice.selected.unwrap_or_default();
                        let title = self.title.clone();
                        let options = &choice.options;
                        kit::select(cx, window, choice.id, title, options, selected, change)
                    }
                })
            }
            Control::Button {
                id,
                label,
                tone,
                busy,
                press,
                ..
            } => Some(
                kit::button(id, label, tone, move |event, window, cx| {
                    press(event, window, cx)
                })
                .disabled(busy)
                .into_any_element(),
            ),
            Control::Own(control) => Some(control),
        };
        let row = kit::row(cx, self.title, self.note, after);
        let error = self.error.map(|error| kit::padded(error_line(cx, error)));
        std::iter::once(row).chain(error).collect()
    }
}

/// A row with a switch, which is easier to hit than it looks.
pub fn switch_cell(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    on: bool,
    fixed: bool,
    change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Cell {
    let id: ElementId = id.into();
    let title: SharedString = title.into();
    let change = Rc::new(change);
    let near = change.clone();
    let switch = Toggle::new(id.clone(), title.clone(), on)
        .disabled(fixed)
        .on_change(move |on, window, cx| change(on, window, cx));
    let around = div()
        .id("around-the-switch")
        .h(px(TOUCH_TARGET))
        .flex()
        .items_center()
        .pl(px(8.))
        .when(!fixed, |el| {
            el.on_click(move |_, window, cx| {
                cx.stop_propagation();
                near(!on, window, cx)
            })
        })
        .child(switch);
    Cell::new(ElementId::Name(format!("row-{id}").into()), title)
        .end(End::Own(around.into_any_element()))
}

impl SettingsView {
    /// The rows of `settings` that apply now, on a page of a computer.
    pub(super) fn desktop_rows(
        &mut self,
        settings: &[Setting],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let now = crate::settings::current(cx);
        let mut rows = Vec::new();
        for setting in settings.iter().filter(|setting| setting.applies(&now)) {
            if let Some(row) = self.row(*setting, cx) {
                rows.extend(row.on_desktop(window, cx));
            }
        }
        rows
    }

    /// What a setting is, or `None` where there is nothing to set.
    pub(super) fn row(&self, setting: Setting, cx: &mut Context<Self>) -> Option<Row> {
        self.appearance_row(setting, cx)
            .or_else(|| self.chat_row(setting, cx))
            .or_else(|| self.notification_row(setting, cx))
            .or_else(|| self.calls_row(setting, cx))
            .or_else(|| self.about_row(setting, cx))
            .or_else(|| self.developer_row(setting, cx))
            .or_else(|| self.privacy_setting(setting, cx))
    }

    /// The row of `setting` on a card of a phone, and what goes wrong with it.
    pub(super) fn cell(
        &self,
        setting: Setting,
        row: Row,
        cx: &mut Context<Self>,
    ) -> (Cell, Option<SharedString>) {
        let theme = cx.theme().clone();
        let id = ElementId::Name(format!("setting-{setting:?}").into());
        let fact = row.note.filter(|_| row.fact);
        let cell = match row.control {
            Control::Nothing => Cell::new(id, row.title),
            Control::Switch {
                id,
                on,
                fixed,
                change,
            } => switch_cell(id, row.title, on, fixed, move |on, window, cx| {
                change(on, window, cx)
            }),
            Control::Choice(choice) => Cell::new(id, row.title)
                .value(
                    choice
                        .selected
                        .and_then(|index| choice.options.get(index).cloned()),
                )
                .end(End::Chevron)
                .on_press(cx.listener(move |this, _, window, cx| {
                    this.push(Screen::Choice(setting), window, cx)
                })),
            Control::Button {
                id,
                tone,
                busy,
                leads,
                press,
                ..
            } => {
                let cell = Cell::new(id, row.action.unwrap_or(row.title));
                let cell = if busy {
                    cell.end(End::Busy).color(theme.muted_foreground)
                } else {
                    cell.on_press(move |event, window, cx| press(event, window, cx))
                };
                match tone {
                    _ if leads => cell.end(End::Chevron),
                    _ if busy => cell,
                    Tone::Critical | Tone::CriticalSoft => cell.color(theme.danger),
                    _ => cell.color(theme.primary),
                }
            }
            Control::Own(control) => Cell::own(id, control),
        };
        (cell.detail(fact), row.error)
    }
}
