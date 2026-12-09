use gpui_kit::component::Theme;
use gpui_kit::{App, Hsla, rgb};

pub fn brand() -> Hsla {
    rgb(0xe5517c).into()
}

pub fn init(cx: &mut App) {
    Theme::sync_system_appearance(None, cx);
    apply_brand(cx);
}

fn apply_brand(cx: &mut App) {
    // `Theme::update` keeps the component tokens in step with the colors.
    Theme::update(cx, |theme| {
        let brand = brand();
        let white = rgb(0xffffff).into();
        theme.primary = brand;
        theme.primary_hover = brand.opacity(0.9);
        theme.primary_active = brand.opacity(0.8);
        theme.primary_foreground = white;
        theme.button_primary = brand;
        theme.button_primary_hover = brand.opacity(0.9);
        theme.button_primary_active = brand.opacity(0.8);
        theme.button_primary_foreground = white;
        theme.ring = brand;
    });
}
