//! The text of a code block as a unit of the message's selection: GPUI's
//! `StyledText` with the selection painted behind it and the mouse listening.

use gpui::{
    App, Bounds, CursorStyle, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, Pixels, StyledText, Window,
};

use super::inline::{Geometry, selection_quads};
use super::selectable::{SelectionHandle, UnitText};

pub struct CodeText {
    id: ElementId,
    styled: StyledText,
    text: String,
    selection: SelectionHandle,
    unit: usize,
    color: Hsla,
}

impl CodeText {
    /// `styled` shows `text`, highlighted; `color` paints the selection.
    pub fn new(
        id: impl Into<ElementId>,
        styled: StyledText,
        text: String,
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
        }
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
        self.selection.register(
            self.unit,
            bounds,
            layout.clone(),
            UnitText {
                text: self.text.clone(),
                edits: Vec::new(),
            },
        );
        let selection = self
            .selection
            .range_in(self.unit)
            .map(|range| selection_quads(&Geometry::of(&layout), &range, self.color))
            .unwrap_or_default();
        Painted {
            selection,
            hitbox: window.insert_hitbox(bounds, HitboxBehavior::Normal),
        }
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
        for quad in painted.selection.drain(..) {
            window.paint_quad(quad);
        }
        self.styled
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
        window.set_cursor_style(CursorStyle::IBeam, &painted.hitbox);
        self.selection.listen(self.unit, &painted.hitbox, window);
    }
}
