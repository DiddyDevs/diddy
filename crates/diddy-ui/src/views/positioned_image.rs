//! A picture that fills its parent with a focal point and zoom (`imagePos`,
//! #599) and rounded corners: GPUI's `object_fit` has no position, and its
//! `overflow_hidden` clips to a rectangle only, so this element paints the
//! picture itself, at the rectangle `image_pos_model::placement` gives for
//! the box it gets, with the corner radii on the part that shows. Put it in a
//! `.relative()` parent; it fills it like `.absolute().inset_0()`.

use std::sync::Arc;

use diddy_core::profile::ImagePos;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Corners, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    Position, RenderImage, Style, Window, point, px, relative, size,
};

use crate::image_pos_model::{clamped_radius, placement};
use crate::theme::{monochrome_pictures, pictures_rest};

/// The picture `image` over its whole parent, showing the part `pos` asks
/// for, with corners of `rounding`.
pub fn positioned_image(
    image: Arc<RenderImage>,
    pos: Option<ImagePos>,
    rounding: impl Into<Corners<Pixels>>,
) -> impl IntoElement {
    PositionedImage {
        image,
        pos,
        rounding: rounding.into(),
    }
}

/// The picture's size in pixels.
pub fn natural_size(image: &RenderImage) -> (f32, f32) {
    let size = image.size(0);
    (size.width.0 as f32, size.height.0 as f32)
}

struct PositionedImage {
    image: Arc<RenderImage>,
    pos: Option<ImagePos>,
    rounding: Corners<Pixels>,
}

impl Element for PositionedImage {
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
        let mut style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        style.size = size(relative(1.).into(), relative(1.).into());
        (window.request_layout(style, [], cx), ())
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
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        if pictures_rest() {
            return;
        }
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let rect = placement((width, height), natural_size(&self.image), self.pos);
        let drawn = Bounds {
            origin: bounds.origin + point(px(rect.x), px(rect.y)),
            size: size(px(rect.width), px(rect.height)),
        };
        let corners = self
            .rounding
            .map(|radius| px(clamped_radius(f32::from(*radius), width, height)));
        window
            .paint_image(
                bounds,
                drawn,
                corners,
                self.image.clone(),
                0,
                monochrome_pictures(),
            )
            .ok();
    }
}
