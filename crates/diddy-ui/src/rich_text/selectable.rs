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
    App, Bounds, ClipboardItem, DispatchPhase, Element, ElementId, EntityId, FocusHandle, Global,
    GlobalElementId, Hitbox, InspectorElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, Style, TextLayout, Window, actions,
};

use super::code::Lines;
use super::flow::{self, Flow};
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
/// Shares what the unit was drawn from: every visible unit hands one over in
/// every frame, and hardly any is ever selected.
pub enum UnitText {
    Flow(Rc<Flow>),
    Code(SharedString),
    /// A code block of which only the lines `rows` were laid out.
    CodeInView {
        text: SharedString,
        lines: Rc<Lines>,
        rows: Range<usize>,
    },
}

impl UnitText {
    fn text(&self) -> &str {
        match self {
            Self::Flow(flow) => &flow.text,
            Self::Code(text) | Self::CodeInView { text, .. } => text,
        }
    }

    fn edits(&self) -> Vec<Edit> {
        match self {
            Self::Flow(flow) => flow::copy_edits(flow),
            Self::Code(_) | Self::CodeInView { .. } => Vec::new(),
        }
    }
}

struct Unit {
    bounds: Rect,
    hitbox: Hitbox,
    layout: TextLayout,
    text: UnitText,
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
    /// Where the pointer was when the drag was last followed.
    dragged_to: Option<Point<Pixels>>,
    /// The pointer moved over text since the press: a drag, not a click.
    moved: bool,
    focus: Option<FocusHandle>,
    /// The message is not drawn any more; its units stay only for the
    /// selection.
    away: bool,
}

impl State {
    fn drop_unused_units(&mut self) {
        let selected = self.selection.is_some_and(|s| !s.is_empty());
        if self.away && !selected && self.press.is_none() {
            self.units = Vec::new();
        }
    }
}

/// The selection of one message. Cloning shares it.
#[derive(Clone, Default)]
pub struct SelectionHandle(Rc<RefCell<State>>);

impl std::fmt::Debug for SelectionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SelectionHandle")
    }
}

/// The message whose text is selected and the view that shows it.
#[derive(Default)]
struct Active(Option<(SelectionHandle, EntityId)>);

impl Global for Active {}

impl Active {
    fn owned_by(&self, view: EntityId) -> Option<&SelectionHandle> {
        self.0
            .as_ref()
            .filter(|(_, owner)| *owner == view)
            .map(|(handle, _)| handle)
    }

    fn remove(&mut self, view: EntityId) -> bool {
        self.0
            .take_if(|(_, owner)| *owner == view)
            .is_some_and(|(handle, _)| handle.clear())
    }
}

/// A timeline and its thread can be visible side by side.
pub fn active_text(view: EntityId, cx: &App) -> Option<String> {
    cx.try_global::<Active>()?.owned_by(view)?.text()
}

/// The view is leaving its conversation, even if no mouse press preceded it.
pub fn forget_selection(view: EntityId, cx: &mut App) {
    cx.default_global::<Active>().remove(view);
}

/// Makes `handle`, shown in `view`, the one selection, and clears the one
/// before it.
fn activate(handle: &SelectionHandle, view: EntityId, cx: &mut App) {
    let previous = cx
        .default_global::<Active>()
        .0
        .replace((handle.clone(), view))
        .filter(|(previous, _)| !Rc::ptr_eq(&previous.0, &handle.0));
    if let Some((previous, view)) = previous
        && previous.clear()
    {
        cx.notify(view);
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
        let laid_out = || {
            self.layout
                .index_for_position(position)
                .unwrap_or_else(|closest| closest)
        };
        let at = match &self.text {
            UnitText::CodeInView { lines, rows, .. } => {
                let y = f32::from(position.y) - self.bounds.top;
                lines
                    .off_screen(rows, y, f32::from(self.layout.line_height()))
                    .unwrap_or_else(|| lines.bytes(rows).start + laid_out())
            }
            UnitText::Flow(_) | UnitText::Code(_) => laid_out(),
        };
        select::floor_boundary(self.text.text(), at)
    }
}

impl SelectionHandle {
    /// Tells where unit `unit` was laid out this frame.
    pub fn register(
        &self,
        unit: usize,
        bounds: Bounds<Pixels>,
        hitbox: Hitbox,
        layout: TextLayout,
        text: UnitText,
    ) {
        let mut state = self.0.borrow_mut();
        state.away = false;
        if state.units.len() <= unit {
            state.units.resize_with(unit + 1, || None);
        }
        state.units[unit] = Some(Unit {
            bounds: rect_of(bounds),
            hitbox,
            layout,
            text,
        });
    }

    /// The selected bytes of unit `unit`, to paint.
    pub fn range_in(&self, unit: usize) -> Option<Range<usize>> {
        let state = self.0.borrow();
        let len = state.units.get(unit)?.as_ref()?.text.text().len();
        state.selection?.range_in(unit, len)
    }

    /// The selected text, `None` if nothing is selected.
    pub fn text(&self) -> Option<String> {
        let state = self.0.borrow();
        let selection = state.selection.filter(|selection| !selection.is_empty())?;
        let parts = state.units.iter().enumerate().filter_map(|(ix, unit)| {
            let text = &unit.as_ref()?.text;
            let range = selection.range_in(ix, text.text().len())?;
            Some(extract(text.text(), &text.edits(), range))
        });
        let text = join_units(parts);
        (!text.is_empty()).then_some(text)
    }

    /// The message is not drawn any more: its layouts go, unless some of the
    /// text is selected, which can still be copied and dragged on.
    pub fn scrolled_away(&self) {
        let mut state = self.0.borrow_mut();
        state.away = true;
        state.drop_unused_units();
    }

    /// Text came or went in the middle of the message, which numbers all units
    /// anew.
    pub fn forget_units(&self) {
        self.0.borrow_mut().units = Vec::new();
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
        let selected = state.selection.take().is_some_and(|s| !s.is_empty());
        state.drop_unused_units();
        selected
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
        let state = self.0.borrow();
        nearest_unit(
            state
                .units
                .iter()
                .map(|unit| unit.as_ref().map(|unit| unit.bounds)),
            f32::from(position.x),
            f32::from(position.y),
        )
    }

    fn hovered_unit(&self, position: Point<Pixels>, window: &Window) -> Option<usize> {
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        self.0
            .borrow()
            .units
            .iter()
            .enumerate()
            .find_map(|(ix, unit)| {
                let unit = unit.as_ref()?;
                (unit.bounds.contains(x, y) && unit.hitbox.is_hovered(window)).then_some(ix)
            })
    }

    /// The span a press or the pointer at `position` selects in `unit`.
    fn span(&self, unit: usize, position: Point<Pixels>, granularity: Granularity) -> (Pos, Pos) {
        let state = self.0.borrow();
        let Some(Some(found)) = state.units.get(unit) else {
            let at = Pos { unit, offset: 0 };
            return (at, at);
        };
        let range = span_at(found.text.text(), found.offset_at(position), granularity);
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
    fn begin(
        &self,
        unit: usize,
        event: &MouseDownEvent,
        view: EntityId,
        window: &mut Window,
        cx: &mut App,
    ) {
        activate(self, view, cx);
        let granularity = granularity_of(event.click_count);
        let (start, end) = self.span(unit, event.position, granularity);
        let selected = {
            let mut state = self.0.borrow_mut();
            state.moved = false;
            state.dragged_to = None;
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
        cx.notify(view);
    }

    /// The pointer moved with the button held, over `unit`.
    fn drag(
        &self,
        unit: usize,
        position: Point<Pixels>,
        view: EntityId,
        window: &mut Window,
        cx: &mut App,
    ) {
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
        cx.notify(view);
    }

    /// Listens to left mouse presses across all registered units of this
    /// message. Dragging, mouse-up and outside deselection are handled once
    /// per window by [`paint_selection_listeners`].
    pub fn listen_press(&self, window: &mut Window) {
        // Only the view with the text is redrawn while selecting in it.
        let view = window.current_view();
        let handle = self.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            if let Some(unit) = handle.hovered_unit(event.position, window) {
                handle.begin(unit, event, view, window, cx);
            }
        });
    }

    fn on_mouse_move(
        &self,
        event: &MouseMoveEvent,
        view: EntityId,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.0.borrow().press.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // The button was let go where we did not see it.
            self.0.borrow_mut().press = None;
            return;
        }
        if self.0.borrow_mut().dragged_to.replace(event.position) == Some(event.position) {
            return;
        }
        if let Some(nearest) = self.nearest(event.position) {
            self.drag(nearest, event.position, view, window, cx);
        }
    }

    fn on_mouse_up(&self) {
        self.0.borrow_mut().press = None;
    }
}

/// Zero-size element painted alongside a message's text units so the message
/// installs one press listener instead of three listeners per unit.
pub(super) struct SelectionListener(SelectionHandle);

impl SelectionListener {
    pub(super) fn new(handle: SelectionHandle) -> Self {
        Self(handle)
    }
}

impl Element for SelectionListener {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        self.0.listen_press(window);
    }
}

/// Installs one set of window-level mouse listeners for the active text
/// selection (drag, release and outside-click deselection), avoiding hundreds
/// of per-unit closures every frame.
pub fn paint_selection_listeners(window: &mut Window) {
    window.on_mouse_event(|event: &MouseDownEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
            return;
        }
        let active = cx
            .try_global::<Active>()
            .and_then(|active| active.0.clone());
        if let Some((handle, view)) = active
            && !handle.contains(event.position)
            && handle.clear()
        {
            cx.notify(view);
        }
    });
    window.on_mouse_event(|event: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let active = cx
            .try_global::<Active>()
            .and_then(|active| active.0.clone());
        if let Some((handle, view)) = active {
            handle.on_mouse_move(event, view, window, cx);
        }
    });
    window.on_mouse_event(|event: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
            return;
        }
        let active = cx
            .try_global::<Active>()
            .and_then(|active| active.0.clone());
        if let Some((handle, _)) = active {
            handle.on_mouse_up();
        }
    });
}

/// Copies the selected text. Returns whether there was any.
pub fn copy_active(view: EntityId, cx: &mut App) -> bool {
    match active_text(view, cx) {
        Some(text) => {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            true
        }
        None => false,
    }
}

/// Deselects the active message and redraws it. Returns whether anything was
/// selected.
pub fn clear_active(view: EntityId, cx: &mut App) -> bool {
    let cleared = cx.default_global::<Active>().remove(view);
    if cleared {
        cx.notify(view);
    }
    cleared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selected(view: EntityId) -> (Active, SelectionHandle) {
        let handle = SelectionHandle::default();
        handle.0.borrow_mut().selection = Some(Selection {
            anchor: Pos { unit: 0, offset: 0 },
            focus: Pos { unit: 0, offset: 1 },
        });
        (Active(Some((handle.clone(), view))), handle)
    }

    #[test]
    fn keyboard_room_change_clears_the_reused_view_and_cached_row() {
        let timeline = EntityId::from(1);
        let (mut active, row) = selected(timeline);
        active.remove(timeline);
        assert!(active.owned_by(timeline).is_none());
        assert!(!row.has_selection());
    }

    #[test]
    fn opening_and_closing_a_thread_leaves_the_timeline_selection_private() {
        let timeline = EntityId::from(1);
        let thread = EntityId::from(2);
        let (mut active, _) = selected(timeline);
        assert!(active.owned_by(thread).is_none());
        assert!(!active.remove(thread));
        assert!(
            active
                .owned_by(timeline)
                .is_some_and(SelectionHandle::has_selection)
        );
    }

    #[test]
    fn scrolling_in_the_same_room_keeps_the_selection() {
        let timeline = EntityId::from(1);
        let (active, row) = selected(timeline);
        row.scrolled_away();
        drop(row);
        assert!(
            active
                .owned_by(timeline)
                .is_some_and(SelectionHandle::has_selection)
        );
    }
}
