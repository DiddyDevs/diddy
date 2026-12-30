//! Diddy patch: emoji of COLRv1 fonts. Fedora and others ship Noto Color Emoji
//! in this format only. swash paints the layers of COLRv0 and embedded
//! bitmaps, and finds neither: the glyphs came out empty.

use std::sync::Arc;

use cosmic_text::Font;
use swash::scale::image::{Content, Image};
use swash::zeno::{Placement, Vector};
use vello_cpu::{Glyph, Pixmap, RenderContext, Resources, kurbo::Affine, peniko};

/// The font's file, shared with cosmic-text and not copied.
struct FontFile(Arc<Font>);

impl AsRef<[u8]> for FontFile {
    fn as_ref(&self) -> &[u8] {
        self.0.data()
    }
}

/// Whether the face has paint graphs, which swash cannot draw.
pub(crate) fn is_colr_v1(data: &[u8], face_index: u32) -> bool {
    ttf_parser::RawFace::parse(data, face_index)
        .ok()
        .and_then(|face| face.table(ttf_parser::Tag::from_bytes(b"COLR")))
        .and_then(|table| table.get(..2))
        .is_some_and(|version| u16::from_be_bytes([version[0], version[1]]) >= 1)
}

/// The glyph in colour, `size` pixels to the em and moved by `offset`, cropped
/// to what was painted. `None` if that is nothing.
pub(crate) fn render(
    font: &Arc<Font>,
    face_index: u32,
    glyph_id: u16,
    size: f32,
    offset: Vector,
) -> Option<Image> {
    // Room for what reaches past the em square on every side.
    let side = (size * 3.).ceil().clamp(1., 2048.) as u16;
    let (left, baseline) = (size.round(), (size * 2.).round());

    let data = peniko::Blob::new(Arc::new(FontFile(font.clone())));
    let data = peniko::FontData::new(data, face_index);
    let mut context = RenderContext::new(side, side);
    let mut resources = Resources::new();
    // The image's y axis points down, the offset's up.
    context.set_transform(Affine::translate((
        f64::from(left + offset.x),
        f64::from(baseline - offset.y),
    )));
    context
        .glyph_run(&mut resources, &data)
        .font_size(size)
        .hint(false)
        .fill_glyphs(std::iter::once(Glyph {
            id: u32::from(glyph_id),
            x: 0.,
            y: 0.,
        }))
        .ok()?;
    context.flush();
    let mut pixmap = Pixmap::new(side, side);
    context.render(&mut pixmap, &mut resources);

    // Straight alpha, which the renderer blends.
    let pixels = pixmap.take_rgba8(peniko::ImageAlphaType::Alpha);
    let side = usize::from(side);
    let (mut x0, mut y0, mut x1, mut y1) = (side, side, 0, 0);
    for (index, pixel) in pixels.chunks_exact(4).enumerate() {
        if pixel[3] != 0 {
            let (x, y) = (index % side, index / side);
            (x0, y0) = (x0.min(x), y0.min(y));
            (x1, y1) = (x1.max(x + 1), y1.max(y + 1));
        }
    }
    if x0 >= x1 {
        return None;
    }
    let mut image = Image::new();
    image.content = Content::Color;
    image.placement = Placement {
        left: x0 as i32 - left as i32,
        top: baseline as i32 - y0 as i32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    };
    image.data = pixels
        .chunks_exact(side * 4)
        .take(y1)
        .skip(y0)
        .flat_map(|row| &row[x0 * 4..x1 * 4])
        .copied()
        .collect();
    Some(image)
}
