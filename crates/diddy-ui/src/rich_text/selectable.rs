//! The selection of a message's text: its state, shared by the elements that
//! draw the message, and the mouse and keyboard glue around the rules in
//! [`super::select`].
//!
//! GPUI has no selection across elements, so every text unit of a message (a
//! paragraph, a code block) registers where it was laid out and how to turn a
//! pointer position into a byte offset. A press in one unit, a drag over others
//! and the copy all go through the shared [`SelectionHandle`] of the message.
//! Only one message has a selection at a time, as in a browser. The state lives
//! with the parsed message, so it survives the timeline recycling the row.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, DispatchPhase, FocusHandle, Global, Hitbox, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, TextLayout, Window,
    actions,
};

use super::select::{
    self, Edit, Granularity, Pos, Rect, Selection, dragged, extract, granularity_of, join_units,
    nearest_unit, span_at,
};

/// The key context of a message's text: where the copy and escape keys apply.
pub const CONTEXT: &str = "MessageText";

actions!(message_text, [CopySelection, ClearSelection]);

/// Copy with the platform's shortcut and Escape to deselect, while a message's
/// text has the focus (which it takes when text is selected).
pub fn bind_keys(cx: &mut App) {
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    cx.bind_keys([
        KeyBinding::new(copy, CopySelection, Some(CONTEXT)),
        KeyBinding::new("escape", ClearSelection, Some(CONTEXT)),
    ]);
}

/// What a unit needs to turn selected bytes into text.
pub struct UnitText {
    pub text: String,
    pub edits: Vec<Edit>,
}

struct Unit {
    bounds: Rect,
    layout: TextLayout,
    text: Rc<UnitText>,
}

/// The press that is being dragged.
struct Press {
    origin: (Pos, Pos),
    granularity: Granularity,
}

#[derive(Default)]
struct State {
    selection: Option<Selection>,
    /// Where each unit was laid out in the last frame, by document order.
    units: Vec<Option<Unit>>,
    press: Option<Press>,
    /// The pointer moved over text since the press: a drag, not a click.
    moved: bool,
    focus: Option<FocusHandle>,
}

/// The selection of one message. Cloning shares it.
#[derive(Clone, Default)]
pub struct SelectionHandle(Rc<RefCell<State>>);

impl std::fmt::Debug for SelectionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SelectionHandle")
    }
}

/// The message whose text is selected, wherever it is on screen.
#[derive(Default)]
struct Active(Option<SelectionHandle>);

impl Global for Active {}

/// The selected text of the message that has a selection, for the menu and
/// the keyboard.
pub fn active_text(cx: &App) -> Option<String> {
    cx.try_global::<Active>()?.0.as_ref()?.text()
}

/// Makes `handle` the one selection, and clears the one before it.
fn activate(handle: &SelectionHandle, cx: &mut App) {
    let previous = cx
        .default_global::<Active>()
        .0
        .replace(handle.clone())
        .filter(|previous| !Rc::ptr_eq(&previous.0, &handle.0));
    if let Some(previous) = previous {
        previous.clear();
    }
}

fn rect_of(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        left: f32::from(bounds.left()),
        top: f32::from(bounds.top()),
        right: f32::from(bounds.right()),
        bottom: f32::from(bounds.bottom()),
    }
}

impl Unit {
    /// The byte offset of the text under `position`, or the closest one.
    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let at = self
            .layout
            .index_for_position(position)
            .unwrap_or_else(|closest| closest);
        select::floor_boundary(&self.text.text, at)
    }
}

impl SelectionHandle {
    /// Tells where unit `unit` was laid out this frame.
    pub fn register(
        &self,
        unit: usize,
        bounds: Bounds<Pixels>,
        layout: TextLayout,
        text: UnitText,
    ) {
        let mut state = self.0.borrow_mut();
        if state.units.len() <= unit {
            state.units.resize_with(unit + 1, || None);
        }
        state.units[unit] = Some(Unit {
            bounds: rect_of(bounds),
            layout,
            text: Rc::new(text),
        });
    }

    /// The selected bytes of unit `unit`, to paint.
    pub fn range_in(&self, unit: usize) -> Option<Range<usize>> {
        let state = self.0.borrow();
        let len = state.units.get(unit)?.as_ref()?.text.text.len();
        state.selection?.range_in(unit, len)
    }

    /// The selected text, `None` if nothing is selected.
    pub fn text(&self) -> Option<String> {
        let state = self.0.borrow();
        let selection = state.selection.filter(|selection| !selection.is_empty())?;
        let parts = state.units.iter().enumerate().filter_map(|(ix, unit)| {
            let text = &unit.as_ref()?.text;
            let range = selection.range_in(ix, text.text.len())?;
            Some(extract(&text.text, &text.edits, range))
        });
        let text = join_units(parts);
        (!text.is_empty()).then_some(text)
    }

    pub fn has_selection(&self) -> bool {
        self.0
            .borrow()
            .selection
            .is_some_and(|selection| !selection.is_empty())
    }

    /// Whether the last press turned into a drag, so the mouse-up is no click.
    pub fn moved(&self) -> bool {
        self.0.borrow().moved
    }

    /// Deselects. Returns whether anything was selected.
    pub fn clear(&self) -> bool {
        let mut state = self.0.borrow_mut();
        state.press = None;
        state.selection.take().is_some_and(|s| !s.is_empty())
    }

    /// The handle that takes the keyboard focus while text is selected, so
    /// Copy and Escape reach this message.
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.0
            .borrow_mut()
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn take_focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.0.borrow().focus.clone();
        if let Some(handle) = handle {
            window.focus(&handle, cx);
        }
    }

    fn contains(&self, position: Point<Pixels>) -> bool {
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        self.0
            .borrow()
            .units
            .iter()
            .flatten()
            .any(|unit| unit.bounds.contains(x, y))
    }

    fn nearest(&self, position: Point<Pixels>) -> Option<usize> {
        let rects: Vec<Option<Rect>> = self
            .0
            .borrow()
            .units
            .iter()
            .map(|unit| unit.as_ref().map(|unit| unit.bounds))
            .collect();
        nearest_unit(&rects, f32::from(position.x), f32::from(position.y))
    }

    /// The span a press or the pointer at `position` selects in `unit`.
    fn span(&self, unit: usize, position: Point<Pixels>, granularity: Granularity) -> (Pos, Pos) {
        let state = self.0.borrow();
        let Some(Some(found)) = state.units.get(unit) else {
            let at = Pos { unit, offset: 0 };
            return (at, at);
        };
        let range = span_at(&found.text.text, found.offset_at(position), granularity);
        (
            Pos {
                unit,
                offset: range.start,
            },
            Pos {
                unit,
                offset: range.end,
            },
        )
    }

    /// A press of the left button on unit `unit`: starts a selection, or with
    /// shift extends the one there is.
    fn begin(&self, unit: usize, event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
        activate(self, cx);
        let granularity = granularity_of(event.click_count);
        let (start, end) = self.span(unit, event.position, granularity);
        let selected = {
            let mut state = self.0.borrow_mut();
            state.moved = false;
            match state.selection {
                Some(previous) if event.modifiers.shift && granularity == Granularity::Char => {
                    state.selection = Some(Selection {
                        anchor: previous.anchor,
                        focus: start,
                    });
                    state.press = Some(Press {
                        origin: (previous.anchor, previous.anchor),
                        granularity,
                    });
                }
                _ => {
                    state.selection = Some(Selection {
                        anchor: start,
                        focus: end,
                    });
                    state.press = Some(Press {
                        origin: (start, end),
                        granularity,
                    });
                }
            }
            state
                .selection
                .is_some_and(|selection| !selection.is_empty())
        };
        if selected {
            self.take_focus(window, cx);
        }
        window.refresh();
    }

    /// The pointer moved with the button held, over `unit`.
    fn drag(&self, unit: usize, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(granularity) = self.0.borrow().press.as_ref().map(|p| p.granularity) else {
            return;
        };
        let hit = self.span(unit, position, granularity);
        let first_selection = {
            let mut state = self.0.borrow_mut();
            let Some(origin) = state.press.as_ref().map(|press| press.origin) else {
                return;
            };
            let selection = dragged(origin, hit);
            if state.selection == Some(selection) {
                return;
            }
            let was_empty = !state.selection.is_some_and(|s| !s.is_empty());
            state.selection = Some(selection);
            state.moved |= !selection.is_empty();
            was_empty && !selection.is_empty()
        };
        if first_selection {
            self.take_focus(window, cx);
        }
        window.refresh();
    }

    /// Listens to the mouse for unit `unit`, whose text sits in `hitbox`.
    /// Called from the element's paint.
    pub fn listen(&self, unit: usize, hitbox: &Hitbox, window: &mut Window) {
        window.on_mouse_event({
            let handle = self.clone();
            let hitbox = hitbox.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                if hitbox.is_hovered(window) {
                    handle.begin(unit, event, window, cx);
                } else if !handle.contains(event.position) && handle.clear() {
                    // A click elsewhere deselects.
                    window.refresh();
                }
            }
        });
        window.on_mouse_event({
            let handle = self.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || handle.0.borrow().press.is_none() {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    // The button was let go where we did not see it.
                    handle.0.borrow_mut().press = None;
                    return;
                }
                // Every unit of the message listens; the closest one acts.
                if handle.nearest(event.position) == Some(unit) {
                    handle.drag(unit, event.position, window, cx);
                }
            }
        });
        window.on_mouse_event({
            let handle = self.clone();
            move |event: &MouseUpEvent, phase, _, _| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    handle.0.borrow_mut().press = None;
                }
            }
        });
    }
}

/// Copies the selected text. Returns whether there was any.
pub fn copy_active(cx: &mut App) -> bool {
    match active_text(cx) {
        Some(text) => {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            true
        }
        None => false,
    }
}

/// Deselects the active message. Returns whether anything was selected.
pub fn clear_active(cx: &mut App) -> bool {
    cx.try_global::<Active>()
        .and_then(|active| active.0.clone())
        .is_some_and(|handle| handle.clear())
}
