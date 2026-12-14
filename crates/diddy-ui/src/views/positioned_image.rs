//! A picture that fills its parent with a focal point and zoom (`imagePos`,
//! #599): GPUI's `object_fit` has no position, so this element lays the
//! picture out itself, at the rectangle `image_pos_model::placement` gives
//! for the box it gets, clipped to that box. Put it in a `.relative()`
//! parent; it fills it like `.absolute().inset_0()`.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use diddy_core::profile::ImagePos;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, ElementId, GlobalElementId, Image,
    ImageSource, InspectorElementId, LayoutId, ObjectFit, Pixels, Position, Style, Window, point,
    px, relative, size,
};

use crate::image_pos_model::placement;
use crate::theme::img;

/// The picture `source` over its whole parent, showing the part `pos`
/// asks for. Falls back to a plain centred cover while its size is unknown.
pub fn positioned_image(
    id: impl Into<ElementId>,
    source: ImageSource,
    pos: Option<ImagePos>,
    cx: &mut App,
) -> AnyElement {
    let id = id.into();
    match natural_size(&source, cx) {
        Some(natural) if pos.is_some() => PositionedImage {
            id,
            source,
            natural,
            pos,
            child: None,
        }
        .into_any_element(),
        // GPUI only steps through the frames of a picture that has an id.
        _ => img(source)
            .id(id)
            .absolute()
            .inset_0()
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
    }
}

/// Sizes read from the headers of encoded pictures, by GPUI image id.
#[derive(Default)]
struct NaturalSizes(HashMap<u64, Option<(f32, f32)>>);

impl gpui::Global for NaturalSizes {}

/// The picture's size in pixels: of the first frame of a decoded picture,
/// or read from the header of an encoded one (once).
pub fn natural_size(source: &ImageSource, cx: &mut App) -> Option<(f32, f32)> {
    match source {
        ImageSource::Render(image) => {
            let size = image.size(0);
            Some((size.width.0 as f32, size.height.0 as f32))
        }
        ImageSource::Image(image) => *cx
            .default_global::<NaturalSizes>()
            .0
            .entry(image.id)
            .or_insert_with(|| header_size(image)),
        _ => None,
    }
}

fn header_size(image: &Arc<Image>) -> Option<(f32, f32)> {
    let (width, height) = image::ImageReader::new(Cursor::new(&image.bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    (width > 0 && height > 0).then_some((width as f32, height as f32))
}

struct PositionedImage {
    id: ElementId,
    source: ImageSource,
    natural: (f32, f32),
    pos: Option<ImagePos>,
    child: Option<AnyElement>,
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
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rect = placement(
            (f32::from(bounds.size.width), f32::from(bounds.size.height)),
            self.natural,
            self.pos,
        );
        let mut child = img(self.source.clone())
            .id(self.id.clone())
            .w(px(rect.width))
            .h(px(rect.height))
            .object_fit(ObjectFit::Fill)
            .into_any_element();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            child.prepaint_as_root(
                bounds.origin + point(px(rect.x), px(rect.y)),
                size(
                    AvailableSpace::Definite(px(rect.width)),
                    AvailableSpace::Definite(px(rect.height)),
                ),
                window,
                cx,
            );
        });
        self.child = Some(child);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = &mut self.child {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                child.paint(window, cx);
            });
        }
    }
}
