//! Colors for light and dark mode, following the system appearance.

use gpui::{App, Global, Hsla, Window, WindowAppearance, rgb};

pub fn brand() -> Hsla {
    rgb(0xe5517c).into()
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
    pub fn light() -> Self {
        let brand = brand();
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

    pub fn dark() -> Self {
        let brand = brand();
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

    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
        }
    }

    /// Placeholder text and other de-emphasised text inside inputs.
    pub fn placeholder(&self) -> Hsla {
        let mut color = self.muted_foreground;
        color.a *= 0.8;
        color
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(Theme::for_appearance(cx.window_appearance()));
}

/// Follows the system appearance while `window` is open.
pub fn follow_system_appearance(window: &mut Window) {
    window
        .observe_window_appearance(|window, cx| {
            let theme = Theme::for_appearance(window.appearance());
            if theme.dark != cx.global::<Theme>().dark {
                cx.set_global(theme);
                window.refresh();
            }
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
    fn appearance_picks_palette() {
        assert!(Theme::for_appearance(WindowAppearance::VibrantDark).dark);
        assert!(!Theme::for_appearance(WindowAppearance::Light).dark);
    }

    #[test]
    fn text_contrasts_with_background() {
        for theme in [Theme::light(), Theme::dark()] {
            let delta = (theme.foreground.l - theme.background.l).abs();
            assert!(delta > 0.7, "dark={} delta={delta}", theme.dark);
        }
    }
}
