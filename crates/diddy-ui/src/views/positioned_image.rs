//! A picture that fills its parent with a focal point and zoom (`imagePos`,
//! #599) and rounded corners: GPUI's `object_fit` has no position, and its
//! `overflow_hidden` clips to a rectangle only, so this element paints the
//! picture itself, at the rectangle `image_pos_model::placement` gives for
//! the box it gets, with the corner radii on the part that shows. It also
//! plays a moving picture at its own pace (`animation_model`): the view that
//! shows it renders again only when the frame shown is over. Put it in a
//! `.relative()` parent; it fills it like `.absolute().inset_0()`.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use diddy_core::profile::ImagePos;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Corners, ElementId, GlobalElementId, Image, ImageSource, InspectorElementId,
    LayoutId, Pixels, Position, RenderImage, Style, Window, point, px, relative, size,
};

use crate::animation_model::{playing_frame, plays};
use crate::animations::wake_view;
use crate::image_pos_model::{clamped_radius, placement};
use crate::theme::monochrome_pictures;

/// The picture `source` over its whole parent, showing the part `pos`
/// asks for, with corners of `rounding`. An encoded picture is decoded by
/// GPUI in the background; until then (or if it cannot be read) nothing is
/// drawn. The caller keeps its decoded pixels by claiming the asset, as
/// [`crate::images`] does.
pub fn positioned_image(
    source: ImageSource,
    pos: Option<ImagePos>,
    rounding: Pixels,
) -> impl IntoElement {
    PositionedImage {
        source,
        pos,
        rounding,
    }
}

/// Where the shared clock of all moving pictures started: pictures that show
/// the same file stay in step.
fn clock() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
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
    source: ImageSource,
    pos: Option<ImagePos>,
    rounding: Pixels,
}

impl Element for PositionedImage {
    /// The picture, once it is decoded.
    type RequestLayoutState = Option<Arc<RenderImage>>;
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
    ) -> (LayoutId, Option<Arc<RenderImage>>) {
        let mut style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        style.size = size(relative(1.).into(), relative(1.).into());
        let data = match &self.source {
            ImageSource::Render(data) => Some(data.clone()),
            // Redraws this view when it is decoded.
            ImageSource::Image(image) => image.clone().use_render_image(window, cx),
            _ => None,
        };
        (window.request_layout(style, [], cx), data)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Option<Arc<RenderImage>>,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        data: &mut Option<Arc<RenderImage>>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(data) = data.take().filter(|data| data.frame_count() > 0) else {
            return;
        };
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let first = data.size(0);
        let rect = placement(
            (width, height),
            (first.width.0 as f32, first.height.0 as f32),
            self.pos,
        );
        let drawn = Bounds {
            origin: bounds.origin + point(px(rect.x), px(rect.y)),
            size: size(px(rect.width), px(rect.height)),
        };
        let radius = px(clamped_radius(f32::from(self.rounding), width, height));
        let frame = frame_to_paint(&data, window, cx);
        window
            .paint_image(
                bounds,
                drawn,
                Corners::all(radius),
                data,
                frame,
                monochrome_pictures(),
            )
            .ok();
    }
}

/// The frame to paint now. A moving picture asks for the view to render
/// again when that frame is over, unless it should stand still: while no
/// window of the app is active, or with reduced motion (like GPUI).
fn frame_to_paint(data: &RenderImage, window: &Window, cx: &mut App) -> usize {
    let count = data.frame_count();
    if !plays(count, cx.reduce_motion(), window.is_window_active()) {
        return 0;
    }
    let delay = |ix| u32::try_from(Duration::from(data.delay(ix)).as_millis()).unwrap_or(0);
    let elapsed = u64::try_from(clock().elapsed().as_millis()).unwrap_or(u64::MAX);
    let (ix, wait) = playing_frame(count, delay, elapsed);
    if let Some(wait) = wait {
        wake_view(window.current_view(), Duration::from_millis(wait), cx);
    }
    ix
}
