//! A text system that keeps what another one shaped.

use std::{
    borrow::Cow,
    hash::{BuildHasher as _, RandomState},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use gpui::{
    Bounds, DevicePixels, Font, FontId, FontMetrics, FontRun, GlyphId, Hsla, LineLayout,
    MissingGlyphSink, Pixels, PlatformTextSystem, RenderGlyphParams, ShapedGlyph, ShapedRun, Size,
    TextRenderingMode,
};

// The same store as behind the lines of Linux and the browser.
#[path = "../../../../vendor/gpui_renderer_wgpu/src/recent.rs"]
mod recent;
use recent::Recent;

/// How many bytes the kept lines may take, as on Linux.
const KEPT_BYTES: usize = 2 << 20;
/// A longer text is not kept. Few of them would push out all the others.
const LONGEST_KEPT_LINE: usize = 2048;

/// What the layout of a line depends on, besides the loaded fonts.
struct Key {
    text: Box<str>,
    /// The bits, as nothing else is the same for sure.
    font_size: u32,
    font_runs: Box<[FontRun]>,
}

struct Kept {
    lines: Recent<Key, LineLayout>,
    /// Goes up when fonts are added: a line shaped meanwhile may be of the old ones.
    fonts: u64,
}

/// Neither CoreText nor DirectWrite reports missing glyphs, so a line that is not shaped again
/// keeps nothing from the sink.
pub(super) struct KeepingTextSystem {
    shaper: Arc<dyn PlatformTextSystem>,
    kept: Mutex<Kept>,
    hasher: RandomState,
}

impl KeepingTextSystem {
    pub(super) fn new(shaper: Arc<dyn PlatformTextSystem>) -> Self {
        Self {
            shaper,
            kept: Mutex::new(Kept {
                // It holds up to this much twice.
                lines: Recent::new(KEPT_BYTES / 2),
                fonts: 0,
            }),
            hasher: RandomState::new(),
        }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn copy_layout(layout: &LineLayout) -> LineLayout {
    LineLayout {
        font_size: layout.font_size,
        width: layout.width,
        ascent: layout.ascent,
        descent: layout.descent,
        runs: layout.runs.clone(),
        len: layout.len,
    }
}

/// The bytes that `layout` and its key take when they are kept.
fn kept_size(key: &Key, layout: &LineLayout) -> usize {
    let glyphs: usize = layout.runs.iter().map(|run| run.glyphs.len()).sum();
    size_of::<(u64, Key, LineLayout, usize)>()
        + key.text.len()
        + size_of_val(&*key.font_runs)
        + layout.runs.len() * size_of::<ShapedRun>()
        + glyphs * size_of::<ShapedGlyph>()
}

impl PlatformTextSystem for KeepingTextSystem {
    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        if text.len() > LONGEST_KEPT_LINE {
            return self.shaper.layout_line(text, font_size, runs);
        }
        let size_bits = f32::from(font_size).to_bits();
        let hash = self.hasher.hash_one((text, size_bits, runs));
        let fonts = {
            let mut kept = self.kept();
            let line = kept.lines.get(hash, |key| {
                key.font_size == size_bits && *key.text == *text && *key.font_runs == *runs
            });
            if let Some(line) = line {
                return copy_layout(line);
            }
            kept.fonts
        };
        // Not under the lock: nothing else has to wait while a line is shaped.
        let layout = self.shaper.layout_line(text, font_size, runs);
        // DirectWrite answers with no runs when it fails, which the next try may not.
        if layout.runs.is_empty() {
            return layout;
        }
        let mut kept = self.kept();
        if kept.fonts == fonts {
            let key = Key {
                text: text.into(),
                font_size: size_bits,
                font_runs: runs.into(),
            };
            let size = kept_size(&key, &layout);
            kept.lines.insert(hash, key, copy_layout(&layout), size);
        }
        layout
    }

    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
        let added = self.shaper.add_fonts(fonts);
        // Also after an error, which may leave some of them added.
        let mut kept = self.kept();
        kept.fonts += 1;
        kept.lines.clear();
        added
    }

    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.shaper.set_missing_glyph_sink(sink);
    }

    fn all_font_names(&self) -> Vec<String> {
        self.shaper.all_font_names()
    }

    fn font_id(&self, descriptor: &Font) -> anyhow::Result<FontId> {
        self.shaper.font_id(descriptor)
    }

    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.shaper.prewarm_fonts(font_ids);
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        self.shaper.font_metrics(font_id)
    }

    fn typographic_bounds(
        &self,
        font_id: FontId,
        glyph_id: GlyphId,
    ) -> anyhow::Result<Bounds<f32>> {
        self.shaper.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> anyhow::Result<Size<f32>> {
        self.shaper.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.shaper.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(
        &self,
        params: &RenderGlyphParams,
    ) -> anyhow::Result<Bounds<DevicePixels>> {
        self.shaper.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
        self.shaper.rasterize_glyph(params, raster_bounds)
    }

    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        self.shaper.recommended_rendering_mode(font_id, font_size)
    }

    fn glyph_dilation_for_color(&self, color: Hsla) -> u8 {
        self.shaper.glyph_dilation_for_color(color)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use gpui::px;

    use super::*;

    /// Counts the lines it shapes.
    #[derive(Default)]
    struct Shaper {
        shaped: AtomicUsize,
        failing: AtomicBool,
        /// Runs once, in the middle of shaping a line.
        meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl PlatformTextSystem for Shaper {
        fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
            self.shaped.fetch_add(1, Ordering::Relaxed);
            let meanwhile = self.meanwhile.lock().ok().and_then(|mut slot| slot.take());
            if let Some(meanwhile) = meanwhile {
                meanwhile();
            }
            let failing = self.failing.load(Ordering::Relaxed);
            let shaped = runs.iter().filter(|_| !failing).map(|run| ShapedRun {
                font_id: run.font_id,
                glyphs: Default::default(),
            });
            LineLayout {
                font_size,
                width: px(text.len() as f32),
                runs: shaped.collect(),
                len: text.len(),
                ..Default::default()
            }
        }

        fn add_fonts(&self, _fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
            Ok(())
        }

        fn all_font_names(&self) -> Vec<String> {
            Vec::new()
        }

        fn font_id(&self, _descriptor: &Font) -> anyhow::Result<FontId> {
            unreachable!()
        }

        fn font_metrics(&self, _font_id: FontId) -> FontMetrics {
            unreachable!()
        }

        fn typographic_bounds(
            &self,
            _font_id: FontId,
            _glyph_id: GlyphId,
        ) -> anyhow::Result<Bounds<f32>> {
            unreachable!()
        }

        fn advance(&self, _font_id: FontId, _glyph_id: GlyphId) -> anyhow::Result<Size<f32>> {
            unreachable!()
        }

        fn glyph_for_char(&self, _font_id: FontId, _ch: char) -> Option<GlyphId> {
            unreachable!()
        }

        fn glyph_raster_bounds(
            &self,
            _params: &RenderGlyphParams,
        ) -> anyhow::Result<Bounds<DevicePixels>> {
            unreachable!()
        }

        fn rasterize_glyph(
            &self,
            _params: &RenderGlyphParams,
            _raster_bounds: Bounds<DevicePixels>,
        ) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
            unreachable!()
        }

        fn recommended_rendering_mode(
            &self,
            _font_id: FontId,
            _font_size: Pixels,
        ) -> TextRenderingMode {
            unreachable!()
        }
    }

    fn systems() -> (Arc<Shaper>, Arc<KeepingTextSystem>) {
        let shaper = Arc::new(Shaper::default());
        let keeping = Arc::new(KeepingTextSystem::new(shaper.clone()));
        (shaper, keeping)
    }

    fn run(len: usize, font: usize) -> [FontRun; 1] {
        [FontRun {
            len,
            font_id: FontId(font),
        }]
    }

    fn shaped(shaper: &Shaper) -> usize {
        shaper.shaped.load(Ordering::Relaxed)
    }

    #[test]
    fn a_line_is_shaped_once() {
        let (shaper, keeping) = systems();
        let first = keeping.layout_line("hello", px(14.), &run(5, 0));
        let again = keeping.layout_line("hello", px(14.), &run(5, 0));
        assert_eq!(shaped(&shaper), 1);
        assert_eq!(again.width, first.width);
        assert_eq!(again.len, first.len);
        assert_eq!(again.runs.len(), first.runs.len());
    }

    #[test]
    fn another_text_size_or_font_is_another_line() {
        let (shaper, keeping) = systems();
        keeping.layout_line("hello", px(14.), &run(5, 0));
        keeping.layout_line("world", px(14.), &run(5, 0));
        keeping.layout_line("hello", px(15.), &run(5, 0));
        keeping.layout_line("hello", px(14.), &run(5, 1));
        assert_eq!(shaped(&shaper), 4);
    }

    #[test]
    fn added_fonts_shape_every_line_again() {
        let (shaper, keeping) = systems();
        keeping.layout_line("hello", px(14.), &run(5, 0));
        assert!(keeping.add_fonts(Vec::new()).is_ok());
        keeping.layout_line("hello", px(14.), &run(5, 0));
        assert_eq!(shaped(&shaper), 2);
    }

    #[test]
    fn a_line_shaped_while_fonts_are_added_is_not_kept() {
        let (shaper, keeping) = systems();
        let adding = keeping.clone();
        if let Ok(mut meanwhile) = shaper.meanwhile.lock() {
            *meanwhile = Some(Box::new(move || {
                assert!(adding.add_fonts(Vec::new()).is_ok());
            }));
        }
        keeping.layout_line("hello", px(14.), &run(5, 0));
        keeping.layout_line("hello", px(14.), &run(5, 0));
        assert_eq!(shaped(&shaper), 2);
    }

    #[test]
    fn a_failed_line_is_tried_again() {
        let (shaper, keeping) = systems();
        shaper.failing.store(true, Ordering::Relaxed);
        keeping.layout_line("hello", px(14.), &run(5, 0));
        shaper.failing.store(false, Ordering::Relaxed);
        let line = keeping.layout_line("hello", px(14.), &run(5, 0));
        assert_eq!(shaped(&shaper), 2);
        assert_eq!(line.runs.len(), 1);
    }

    #[test]
    fn a_very_long_line_is_not_kept() {
        let (shaper, keeping) = systems();
        let text = "a".repeat(LONGEST_KEPT_LINE + 1);
        keeping.layout_line(&text, px(14.), &run(text.len(), 0));
        keeping.layout_line(&text, px(14.), &run(text.len(), 0));
        assert_eq!(shaped(&shaper), 2);
    }
}
