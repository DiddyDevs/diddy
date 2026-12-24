//! An element drawn beside its place, by a distance that only its layout knows.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Point, Window, point, px,
};

type Offset = Box<dyn FnOnce(Bounds<Pixels>) -> Point<Pixels>>;

pub struct Shifted {
    child: AnyElement,
    offset: Option<Offset>,
}

impl Shifted {
    /// Moves `child` down by `share` of its height.
    pub fn down(child: impl IntoElement, share: f32) -> Self {
        Self::by(child, move |bounds| {
            point(px(0.), bounds.size.height * share)
        })
    }

    pub fn by(
        child: impl IntoElement,
        offset: impl FnOnce(Bounds<Pixels>) -> Point<Pixels> + 'static,
    ) -> Self {
        Self {
            child: child.into_any_element(),
            offset: Some(Box::new(offset)),
        }
    }
}

impl Element for Shifted {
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
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let offset = self
            .offset
            .take()
            .map_or_else(Point::default, |offset| offset(bounds));
        window.with_element_offset(offset, |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
