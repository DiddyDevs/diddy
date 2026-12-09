//! Colors for light and dark mode, following the system appearance.

use diddy_core::settings::{Accent, Settings, ThemeMode};
use gpui::{App, Global, Hsla, Window, WindowAppearance, rgb};

use crate::settings;

/// Browser-style default: 16 px is 100 % text size.
const BASE_REM_PX: f32 = 16.;

/// The default brand colour. Code with a theme at hand should use
/// `Theme::primary`, which follows the chosen accent.
pub fn brand() -> Hsla {
    accent_color(Accent::Pink)
}

pub fn accent_color(accent: Accent) -> Hsla {
    match accent {
        Accent::Pink => rgb(0xe5517c).into(),
        Accent::Blue => rgb(0x2563eb).into(),
        Accent::Green => rgb(0x15803d).into(),
        Accent::Violet => rgb(0x7c3aed).into(),
        Accent::Orange => rgb(0xea580c).into(),
    }
}

/// Size of one rem for a font scale in percent. Text sizes are rem based, so
/// this scales all text; fixed pixel sizes (paddings, icons) do not change.
pub fn rem_size(font_scale: u16) -> gpui::Pixels {
    gpui::px(BASE_REM_PX * f32::from(font_scale) / 100.)
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub dark: bool,
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted_foreground: Hsla,
    pub border: Hsla,
    /// Menus and other floating surfaces.
    pub popover: Hsla,
    pub sidebar: Hsla,
    pub sidebar_foreground: Hsla,
    pub sidebar_border: Hsla,
    pub list_hover: Hsla,
    pub list_active: Hsla,
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    pub ghost_hover: Hsla,
    pub ghost_active: Hsla,
    pub input_background: Hsla,
    pub input_border: Hsla,
    pub ring: Hsla,
    pub selection: Hsla,
    pub danger: Hsla,
    pub danger_foreground: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
}

impl Global for Theme {}

impl Theme {
    pub fn light(accent: Hsla) -> Self {
        let brand = accent;
        Self {
            dark: false,
            background: rgb(0xffffff).into(),
            foreground: rgb(0x18181b).into(),
            muted_foreground: rgb(0x71717a).into(),
            border: rgb(0xe4e4e7).into(),
            popover: rgb(0xffffff).into(),
            sidebar: rgb(0xfafafa).into(),
            sidebar_foreground: rgb(0x18181b).into(),
            sidebar_border: rgb(0xe4e4e7).into(),
            list_hover: rgb(0xf0f0f2).into(),
            list_active: rgb(0xe9e9ec).into(),
            primary: brand,
            primary_hover: brand.opacity(0.9),
            primary_active: brand.opacity(0.8),
            primary_foreground: rgb(0xffffff).into(),
            ghost_hover: rgb(0xf0f0f2).into(),
            ghost_active: rgb(0xe4e4e7).into(),
            input_background: rgb(0xffffff).into(),
            input_border: rgb(0xd4d4d8).into(),
            ring: brand,
            selection: brand.opacity(0.25),
            danger: rgb(0xdc2626).into(),
            danger_foreground: rgb(0xffffff).into(),
            success: rgb(0x16a34a).into(),
            warning: rgb(0xd97706).into(),
        }
    }

    pub fn dark(accent: Hsla) -> Self {
        let brand = accent;
        Self {
            dark: true,
            background: rgb(0x18181b).into(),
            foreground: rgb(0xf4f4f5).into(),
            muted_foreground: rgb(0xa1a1aa).into(),
            border: rgb(0x2e2e33).into(),
            popover: rgb(0x26262b).into(),
            sidebar: rgb(0x1f1f23).into(),
            sidebar_foreground: rgb(0xf4f4f5).into(),
            sidebar_border: rgb(0x2e2e33).into(),
            list_hover: rgb(0x2a2a2f).into(),
            list_active: rgb(0x34343a).into(),
            primary: brand,
            primary_hover: brand.opacity(0.9),
            primary_active: brand.opacity(0.8),
            primary_foreground: rgb(0xffffff).into(),
            ghost_hover: rgb(0x2a2a2f).into(),
            ghost_active: rgb(0x34343a).into(),
            input_background: rgb(0x1f1f23).into(),
            input_border: rgb(0x3f3f46).into(),
            ring: brand,
            selection: brand.opacity(0.35),
            danger: rgb(0xef4444).into(),
            danger_foreground: rgb(0xffffff).into(),
            success: rgb(0x22c55e).into(),
            warning: rgb(0xf59e0b).into(),
        }
    }

    /// The palette for the user's settings. `appearance` is the OS setting,
    /// used only when the mode is [`ThemeMode::System`].
    pub fn resolve(settings: &Settings, appearance: WindowAppearance) -> Self {
        let accent = accent_color(settings.accent);
        if is_dark(settings.theme_mode, appearance) {
            Self::dark(accent)
        } else {
            Self::light(accent)
        }
    }

    /// Placeholder text and other de-emphasised text inside inputs.
    pub fn placeholder(&self) -> Hsla {
        let mut color = self.muted_foreground;
        color.a *= 0.8;
        color
    }
}

/// Whether the palette is dark. Forced modes win; `System` follows the OS.
pub fn is_dark(mode: ThemeMode, appearance: WindowAppearance) -> bool {
    match mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    }
}

/// Rebuilds the global palette. Windows must be redrawn afterwards.
pub fn apply(appearance: WindowAppearance, settings: &Settings, cx: &mut App) {
    cx.set_global(Theme::resolve(settings, appearance));
}

pub fn init(cx: &mut App) {
    let appearance = cx.window_appearance();
    let settings = settings::current(cx);
    apply(appearance, &settings, cx);
}

/// Keeps `window` in line with the settings and, under `System`, with the OS
/// appearance while it is open.
pub fn follow_system_appearance(window: &mut Window) {
    window
        .observe_window_appearance(|window, cx| {
            let settings = settings::current(cx);
            apply(window.appearance(), &settings, cx);
            window.refresh();
        })
        .detach();
}

pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_mode_follows_appearance() {
        assert!(is_dark(ThemeMode::System, WindowAppearance::VibrantDark));
        assert!(!is_dark(ThemeMode::System, WindowAppearance::Light));
    }

    #[test]
    fn forced_modes_ignore_appearance() {
        assert!(is_dark(ThemeMode::Dark, WindowAppearance::Light));
        assert!(!is_dark(ThemeMode::Light, WindowAppearance::VibrantDark));
    }

    #[test]
    fn accent_applies_to_primary_colours() {
        let violet = accent_color(Accent::Violet);
        for theme in [Theme::light(violet), Theme::dark(violet)] {
            assert_eq!(theme.primary, violet);
            assert_eq!(theme.ring, violet);
        }
    }

    #[test]
    fn rem_scales_with_font_scale() {
        assert_eq!(rem_size(100), gpui::px(16.));
        assert_eq!(rem_size(130), gpui::px(20.8));
        assert_eq!(rem_size(90), gpui::px(14.4));
    }

    #[test]
    fn text_contrasts_with_background() {
        for theme in [Theme::light(brand()), Theme::dark(brand())] {
            let delta = (theme.foreground.l - theme.background.l).abs();
            assert!(delta > 0.7, "dark={} delta={delta}", theme.dark);
        }
    }
}
