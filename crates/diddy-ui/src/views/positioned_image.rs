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
    AnyElement, App, Bounds, Corners, ElementId, GlobalElementId, Image, ImageSource,
    InspectorElementId, LayoutId, ObjectFit, Pixels, Position, RenderImage, Style, Window, point,
    px, relative, size,
};

use crate::animation_model::{playing_frame, plays};
use crate::animations::wake_view;
use crate::image_pos_model::{clamped_radius, placement};
use crate::theme::{img, monochrome_pictures};

/// The picture `source` over its whole parent, showing the part `pos`
/// asks for, with corners of `rounding`. Falls back to a plain centred
/// cover while the picture cannot be read.
pub fn positioned_image(
    id: impl Into<ElementId>,
    source: ImageSource,
    pos: Option<ImagePos>,
    rounding: Pixels,
    cx: &mut App,
) -> AnyElement {
    let id = id.into();
    match decoded(&source, cx) {
        Some(data) if data.frame_count() > 0 => PositionedImage {
            data,
            pos,
            rounding,
        }
        .into_any_element(),
        // GPUI only steps through the frames of a picture that has an id.
        _ => img(source)
            .id(id)
            .absolute()
            .inset_0()
            .size_full()
            .rounded(rounding)
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
    }
}

/// The decoded pictures of encoded sources, by GPUI image id. Few and small:
/// moving pictures arrive decoded already.
#[derive(Default)]
struct Decoded(HashMap<u64, Option<Arc<RenderImage>>>);

impl gpui::Global for Decoded {}

/// More pictures than this are forgotten (and dropped from GPUI's atlas).
const MAX_DECODED: usize = 16;

/// The frames of `source`, if it is a picture this element can paint.
fn decoded(source: &ImageSource, cx: &mut App) -> Option<Arc<RenderImage>> {
    match source {
        ImageSource::Render(data) => Some(data.clone()),
        ImageSource::Image(image) => {
            if let Some(known) = cx.default_global::<Decoded>().0.get(&image.id) {
                return known.clone();
            }
            let data = image.to_image_data(cx.svg_renderer()).ok();
            let cache = cx.default_global::<Decoded>();
            let dropped: Vec<_> = if cache.0.len() >= MAX_DECODED {
                cache.0.drain().filter_map(|(_, data)| data).collect()
            } else {
                Vec::new()
            };
            cache.0.insert(image.id, data.clone());
            for data in dropped {
                cx.drop_image(data, None);
            }
            data
        }
        _ => None,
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
    data: Arc<RenderImage>,
    pos: Option<ImagePos>,
    rounding: Pixels,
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
        cx: &mut App,
    ) {
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let first = self.data.size(0);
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
        let frame = self.frame(window, cx);
        window
            .paint_image(
                bounds,
                drawn,
                Corners::all(radius),
                self.data.clone(),
                frame,
                monochrome_pictures(),
            )
            .ok();
    }
}

impl PositionedImage {
    /// The frame to paint now. A moving picture asks for the view to render
    /// again when that frame is over, unless it should stand still: while no
    /// window of the app is active, or with reduced motion (like GPUI).
    fn frame(&self, window: &Window, cx: &mut App) -> usize {
        let count = self.data.frame_count();
        if !plays(count, cx.reduce_motion(), window.is_window_active()) {
            return 0;
        }
        let delays: Vec<u32> = (0..count)
            .map(|ix| u32::try_from(Duration::from(self.data.delay(ix)).as_millis()).unwrap_or(0))
            .collect();
        let elapsed = u64::try_from(clock().elapsed().as_millis()).unwrap_or(u64::MAX);
        let (ix, wait) = playing_frame(&delays, elapsed);
        if let Some(wait) = wait {
            wake_view(window.current_view(), Duration::from_millis(wait), cx);
        }
        ix
    }
}
