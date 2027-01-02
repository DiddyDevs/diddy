//! The text of a code block as a unit of the message's selection: GPUI's
//! `StyledText` with the selection painted behind it and the mouse listening.

use gpui::{
    App, Bounds, CursorStyle, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, Pixels, SharedString, StyledText, Window,
};

use super::inline::{Geometry, selection_quads};
use super::selectable::{SelectionHandle, UnitText};

pub struct CodeText {
    id: ElementId,
    styled: StyledText,
    text: SharedString,
    selection: SelectionHandle,
    unit: usize,
    color: Hsla,
    on_paint: Option<OnPaint>,
}

/// What to do when the code is painted.
pub type OnPaint = Box<dyn FnOnce(&mut Window, &mut App)>;

impl CodeText {
    /// `styled` shows `text` or its first lines, highlighted; `text` is what a
    /// selection copies from, and `color` paints it.
    pub fn new(
        id: impl Into<ElementId>,
        styled: StyledText,
        text: SharedString,
        selection: SelectionHandle,
        unit: usize,
        color: Hsla,
    ) -> Self {
        Self {
            id: id.into(),
            styled,
            text,
            selection,
            unit,
            color,
            on_paint: None,
        }
    }

    /// Calls `on_paint` once the code is on screen, not while it is only built.
    pub fn on_first_paint(mut self, on_paint: Option<OnPaint>) -> Self {
        self.on_paint = on_paint;
        self
    }
}

pub struct Painted {
    selection: Vec<gpui::PaintQuad>,
    hitbox: Hitbox,
}

impl Element for CodeText {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.styled.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Painted {
        self.styled
            .prepaint(None, inspector_id, bounds, &mut (), window, cx);
        let layout = self.styled.layout().clone();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.selection.register(
            self.unit,
            bounds,
            hitbox.clone(),
            layout.clone(),
            UnitText::Code(self.text.clone()),
        );
        let selection = self
            .selection
            .range_in(self.unit)
            .map(|range| selection_quads(&Geometry::of(&layout), &range, self.color))
            .unwrap_or_default();
        Painted { selection, hitbox }
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(on_paint) = self.on_paint.take() {
            on_paint(window, cx);
        }
        for quad in painted.selection.drain(..) {
            window.paint_quad(quad);
        }
        self.styled
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
        window.set_cursor_style(CursorStyle::IBeam, &painted.hitbox);
    }
}
