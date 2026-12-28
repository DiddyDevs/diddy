//! A line that is laid out again comes out the same: the lines that `vendor/gpui_renderer_wgpu`
//! keeps in GPUI's text system. That crate is not part of the workspace, so its own tests do not
//! run.
#![cfg(target_os = "linux")]

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{FontId, FontRun, MissingGlyph, MissingGlyphSink, PlatformTextSystem as _, px};
use gpui_renderer_wgpu::CosmicTextSystem;

const INTER: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-Bold.ttf");
const MONO: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf");

/// Counts the reports. While there is a sink, no line is kept.
#[derive(Default)]
struct Missing(AtomicUsize);

impl MissingGlyphSink for Missing {
    fn report(&self, missing: Vec<MissingGlyph>) {
        self.0.fetch_add(missing.len(), Ordering::Relaxed);
    }
}

fn system(fonts: &[&'static [u8]]) -> CosmicTextSystem {
    let system = CosmicTextSystem::new_without_system_fonts("Inter");
    let fonts = fonts.iter().map(|font| Cow::Borrowed(*font)).collect();
    system.add_fonts(fonts).expect("adding fonts");
    system
}

fn inter(system: &CosmicTextSystem) -> FontId {
    let font = system.font_id(&gpui::font("Inter"));
    font.expect("Inter is there")
}

/// The layout of `text`, with the last `bold` bytes in the other font.
fn line(system: &CosmicTextSystem, text: &str, size: f32, bold: usize) -> String {
    let regular = inter(system);
    let bold_font = system.font_id(&gpui::font("Inter").bold());
    let runs = [
        FontRun {
            len: text.len() - bold,
            font_id: regular,
        },
        FontRun {
            len: bold,
            font_id: bold_font.expect("Inter is there"),
        },
    ];
    let runs = if bold == 0 { &runs[..1] } else { &runs[..] };
    format!("{:?}", system.layout_line(text, px(size), runs))
}

#[test]
fn a_kept_line_is_the_line_that_is_shaped() {
    let long = "Many words in one line. ".repeat(200);
    let texts = [
        "",
        "a",
        "Hello, world",
        "Hello, world ",
        "Grüße, Ελληνικά",
        "v\u{304}v",
        "שלום one",
        "two\nlines",
        "a ─ b",
        &long,
    ];
    let kept = system(&[INTER, BOLD, MONO]);
    let shaped = system(&[INTER, BOLD, MONO]);
    shaped.set_missing_glyph_sink(Some(Arc::new(Missing::default())));
    // The second time all but the long one are there already.
    for _ in 0..2 {
        for text in texts {
            for size in [14., 14.5] {
                for bold in [0, 1] {
                    if text.is_char_boundary(text.len().wrapping_sub(bold)) {
                        assert_eq!(
                            line(&kept, text, size, bold),
                            line(&shaped, text, size, bold),
                            "{text:?}, {size}, {bold}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_new_font_shows_in_lines_that_were_there_before() {
    let text = "a ─ b";
    let system_with_both = system(&[INTER, MONO]);
    let system = system(&[INTER]);
    let without = line(&system, text, 14., 0);
    assert_eq!(line(&system, text, 14., 0), without);

    system
        .add_fonts(vec![Cow::Borrowed(MONO)])
        .expect("adding a font");
    let with = line(&system, text, 14., 0);
    assert_ne!(with, without);
    assert_eq!(with, line(&system_with_both, text, 14., 0));
}

#[test]
fn a_missing_glyph_is_reported_each_time() {
    let system = system(&[INTER]);
    // Kept before anyone wants to know.
    line(&system, "a ─ b", 14., 0);
    let missing = Arc::new(Missing::default());
    system.set_missing_glyph_sink(Some(missing.clone()));
    for reports in 1..4 {
        line(&system, "a ─ b", 14., 0);
        assert_eq!(missing.0.load(Ordering::Relaxed), reports);
    }
}
