//! Emoji of a COLRv1 font, as Fedora ships Noto Color Emoji, are painted: the
//! rule that `vendor/gpui_renderer_wgpu` adds to GPUI's text system. That crate
//! is not part of the workspace, so its own tests do not run.
//!
//! `fonts/colr-v1.ttf` has one emoji, a red square without a COLRv0 layer or an
//! outline of its own.
#![cfg(target_os = "linux")]

use std::borrow::Cow;

use gpui::{FontRun, GlyphId, PlatformTextSystem as _, RenderGlyphParams, font, point, px};
use gpui_renderer_wgpu::CosmicTextSystem;

#[test]
fn an_emoji_of_paint_graphs_is_drawn_in_its_colours() {
    let text = CosmicTextSystem::new_without_system_fonts("Diddy Colr Test");
    let file = include_bytes!("fonts/colr-v1.ttf");
    text.add_fonts(vec![Cow::Borrowed(file)])
        .expect("the font loads");
    let font_id = text
        .font_id(&font("Diddy Colr Test"))
        .expect("the family is there");
    let line = text.layout_line(
        "\u{1f600}",
        px(32.),
        &[FontRun {
            len: "\u{1f600}".len(),
            font_id,
        }],
    );
    let glyph = &line.runs[0].glyphs[0];
    assert_ne!(glyph.id, GlyphId(0));
    let params = RenderGlyphParams {
        font_id: line.runs[0].font_id,
        glyph_id: glyph.id,
        font_size: px(32.),
        subpixel_variant: point(0, 0),
        scale_factor: 1.,
        is_emoji: glyph.is_emoji,
        subpixel_rendering: false,
        dilation: 0,
    };

    let bounds = text.glyph_raster_bounds(&params).expect("bounds");
    // The square is 0.8 of the em in both directions and stands on the baseline.
    assert!((25..=27).contains(&bounds.size.width.0), "{bounds:?}");
    assert!((25..=27).contains(&bounds.size.height.0), "{bounds:?}");
    assert!((-27..=-25).contains(&bounds.origin.y.0), "{bounds:?}");

    let (size, pixels) = text.rasterize_glyph(&params, bounds).expect("pixels");
    assert_eq!(pixels.len() as i32, size.width.0 * size.height.0 * 4);
    // Blue, green, red, alpha.
    let middle = (size.height.0 / 2 * size.width.0 + size.width.0 / 2) as usize * 4;
    assert_eq!(pixels[middle..middle + 4], [0, 0, 255, 255]);
}
