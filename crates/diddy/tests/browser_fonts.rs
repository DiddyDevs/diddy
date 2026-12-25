//! Which font the browser client draws with when it asks for one it does not have: the rule that
//! `vendor/gpui_renderer_wgpu` adds to GPUI's text system. That crate is not part of the workspace,
//! so its own tests do not run.
#![cfg(target_os = "linux")]

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{FontWeight, TextSystem};
use gpui_renderer_wgpu::CosmicTextSystem;

#[test]
fn a_missing_font_is_drawn_with_inter() {
    // As GPUI's web platform builds it: no system fonts, and IBM Plex Sans as the system font,
    // which Diddy does not bundle.
    let system = Arc::new(CosmicTextSystem::new_without_system_fonts("IBM Plex Sans"));
    let text = TextSystem::new(system.clone());
    // Only Inter: whatever resolves is Inter.
    text.add_fonts(vec![
        Cow::Borrowed(include_bytes!("../../../assets/fonts/Inter-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../../../assets/fonts/Inter-Medium.ttf")),
    ])
    .expect("adding Inter");

    // A tooltip: outside the window's root style, so in GPUI's default family, at medium weight.
    let mut tooltip = gpui::font(".SystemUIFont");
    tooltip.weight = FontWeight::MEDIUM;
    let id = text.resolve_font(&tooltip);
    let (weight, _) = system.font_weight_and_style(id).expect("a loaded face");
    assert_eq!(weight, FontWeight::MEDIUM);

    // Families the browser does not have. Resolving panics when GPUI's fallbacks are missing too.
    for family in ["monospace", "Comic Sans MS"] {
        text.resolve_font(&gpui::font(family));
    }
}
