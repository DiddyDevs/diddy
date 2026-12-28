//! Text on Linux looks the same whether the installed fonts are read early or not: what
//! `vendor/gpui_renderer_wgpu` adds to GPUI's text system. That crate is not part of the workspace,
//! so its own tests do not run.
#![cfg(target_os = "linux")]

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{FontRun, PlatformTextSystem as _, TextSystem};
use gpui_renderer_wgpu::CosmicTextSystem;

/// The families there are, and a line that also needs fonts Diddy does not bundle.
fn names_and_line() -> (Vec<String>, String) {
    let system = Arc::new(CosmicTextSystem::new("IBM Plex Sans"));
    let text = TextSystem::new(system.clone());
    text.add_fonts(vec![Cow::Borrowed(include_bytes!(
        "../../../assets/fonts/Inter-Regular.ttf"
    ))])
    .expect("adding Inter");
    let line = "Grüße 你好 שלום 🎉";
    let run = FontRun {
        len: line.len(),
        font_id: text.resolve_font(&gpui::font("Inter")),
    };
    let layout = system.layout_line(line, gpui::px(14.), &[run]);
    (text.all_font_names(), format!("{layout:?}"))
}

#[test]
fn fonts_read_early_are_the_same_fonts() {
    let as_always = names_and_line();
    assert!(as_always.0.iter().any(|name| name == "Inter"));

    gpui_renderer_wgpu::prewarm();
    assert_eq!(names_and_line(), as_always);
    // Taken: the next one reads them itself again.
    assert_eq!(names_and_line(), as_always);
}
