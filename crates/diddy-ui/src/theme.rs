//! Colors for light and dark mode, following the system appearance.

use diddy_core::settings::{Accent, Settings, ThemeMode};
use gpui::{App, Global, Hsla, Window, WindowAppearance, rgb};

use crate::settings;

/// Browser-style default: 16 px is 100 % text size.
const BASE_REM_PX: f32 = 16.;

/// The Diddy brand colour (logo, marketing). Not a theme colour: the app's
/// primary colour follows the theme, see [`Theme::primary`].
pub fn brand() -> Hsla {
    rgb(0xe5517c).into()
}

/// The primary colour of an accent preset; `None` keeps the theme's own, as
/// in the previous client.
pub fn accent_color(accent: Accent) -> Option<Hsla> {
    match accent {
        Accent::Default => None,
        Accent::Pink => Some(rgb(0xe5517c).into()),
        Accent::Blue => Some(rgb(0x2563eb).into()),
        Accent::Green => Some(rgb(0x15803d).into()),
        Accent::Violet => Some(rgb(0x7c3aed).into()),
        Accent::Orange => Some(rgb(0xea580c).into()),
    }
}

/// The swatch colour of an accent preset in the settings: the theme's own
/// primary for [`Accent::Default`].
pub fn swatch_color(accent: Accent, dark: bool) -> Hsla {
    accent_color(accent).unwrap_or_else(|| {
        if dark {
            rgb(0xbdb6ec).into()
        } else {
            rgb(0x1858d5).into()
        }
    })
}

/// Size of one rem for a font scale in percent. Text sizes are rem based, so
/// this scales all text; fixed pixel sizes (paddings, icons) do not change.
pub fn rem_size(font_scale: u16) -> gpui::Pixels {
    gpui::px(BASE_REM_PX * f32::from(font_scale) / 100.)
}

/// The UI font family. The previous client used the system font on macOS and
/// Inter everywhere else; GPUI has no system UI font on Linux and Windows
/// that we could rely on, so Inter is bundled (`assets.rs`).
pub const fn ui_font() -> &'static str {
    if cfg!(target_os = "macos") {
        ".SystemUIFont"
    } else {
        "Inter"
    }
}

/// Radii of the previous client (`--diddy-radius-*` in its `index.css`).
pub mod radius {
    use gpui::{Pixels, px};

    /// Cards and dialogs.
    pub const CARD: Pixels = px(18.);
    /// Panels.
    pub const PANEL: Pixels = px(16.);
    /// List rows and rail buttons.
    pub const ROW: Pixels = px(12.);
    /// Buttons and inputs.
    pub const CONTROL: Pixels = px(10.);
    /// Sign-in cards (previous client's `AuthCard`).
    pub const CARD_AUTH: Pixels = px(20.);
}

/// Type scale of the previous client (`--diddy-fs-*`), in px at 100 % text size.
pub mod font_size {
    pub const CAPTION2: f32 = 11.;
    pub const CAPTION: f32 = 12.;
    pub const BODY: f32 = 13.;
    pub const CALLOUT: f32 = 15.;
    pub const HEADLINE: f32 = 17.;
    pub const TITLE2: f32 = 22.;
    pub const TITLE1: f32 = 28.;
}

/// Mixes two colours in sRGB, `t` of `b` and the rest of `a`.
fn mix(a: u32, b: u32, t: f32) -> Hsla {
    let channel = |shift: u32| {
        let a = ((a >> shift) & 0xff) as f32;
        let b = ((b >> shift) & 0xff) as f32;
        (a + (b - a) * t) / 255.
    };
    gpui::Rgba {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.,
    }
    .into()
}

/// `0xRRGGBB` colour with an alpha.
fn rgba_of(hex: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(hex)).opacity(alpha)
}

/// Colours of the previous client's two default themes: the folds `Light`
/// theme with Diddy's primary, and its `Dark` theme (`cinny/src/colors.css.ts`
/// and `index.css`). Names follow its tokens: `Background` is the window
/// behind the card and the navigation, `Surface` the main area.
#[derive(Clone, Debug)]
pub struct Theme {
    pub dark: bool,
    /// Window background, visible around the card and behind the space rail.
    pub window: Hsla,
    /// Main area (timeline, dialogs): folds `Surface`.
    pub background: Hsla,
    pub foreground: Hsla,
    /// Secondary text (timestamps, topics).
    pub muted_foreground: Hsla,
    /// Hairlines: `--diddy-separator`.
    pub border: Hsla,
    /// Menus and other floating surfaces.
    pub popover: Hsla,
    /// Navigation column (room list): a mix of `Background` and `Surface`.
    pub sidebar: Hsla,
    pub sidebar_foreground: Hsla,
    pub sidebar_border: Hsla,
    /// Quiet fill under the pointer: `--diddy-hover`.
    pub list_hover: Hsla,
    /// Selected row: `--diddy-selected`.
    pub list_active: Hsla,
    /// Raised panels and chips: folds `SurfaceVariant`.
    pub surface_variant: Hsla,
    /// Its line colour (`ContainerLine`): borders of code, chips.
    pub surface_variant_line: Hsla,
    /// Secondary buttons (`Secondary.Container` and its states).
    pub secondary: Hsla,
    pub secondary_hover: Hsla,
    pub secondary_active: Hsla,
    pub secondary_line: Hsla,
    /// Card and header hairlines (`Surface.ContainerLine`).
    pub card_line: Hsla,
    /// Links in text and messages (`Link.Main`, `--tc-link`).
    pub link: Hsla,
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    /// Tinted container for secondary actions: folds `Primary.Container`.
    pub primary_container: Hsla,
    pub primary_on_container: Hsla,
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
    /// Soft fills of the call controls: folds `Critical.Container` / `OnContainer`.
    pub critical_container: Hsla,
    pub critical_on_container: Hsla,
    /// Folds `Success.Container` / `OnContainer`.
    pub success_container: Hsla,
    pub success_on_container: Hsla,
    /// Floating material (call bar, call cards): `Surface` at 78 %.
    pub material: Hsla,
    /// Shadow of the main card and menus (`--diddy-shadow-2`).
    pub shadow: Hsla,
}

impl Global for Theme {}

impl Theme {
    pub fn light(accent: Option<Hsla>) -> Self {
        let primary = accent.unwrap_or_else(|| rgb(0x1858d5).into());
        let (hover, active) = match accent {
            Some(_) => (primary.opacity(0.9), primary.opacity(0.8)),
            None => (rgb(0x164fc0).into(), rgb(0x144bb5).into()),
        };
        Self {
            dark: false,
            window: rgb(0xf2f2f2).into(),
            background: rgb(0xffffff).into(),
            foreground: rgb(0x000000).into(),
            muted_foreground: rgba_of(0x000000, 0.6),
            border: rgba_of(0x000000, 0.09),
            popover: rgb(0xffffff).into(),
            sidebar: mix(0xf2f2f2, 0xffffff, 0.45),
            sidebar_foreground: rgb(0x000000).into(),
            sidebar_border: rgba_of(0x000000, 0.09),
            list_hover: rgba_of(0x000000, 0.045),
            list_active: rgba_of(0x000000, 0.06),
            surface_variant: rgb(0xf2f2f2).into(),
            surface_variant_line: rgb(0xcccccc).into(),
            secondary: rgb(0xd9d9d9).into(),
            secondary_hover: rgb(0xcccccc).into(),
            secondary_active: rgb(0xbfbfbf).into(),
            secondary_line: rgb(0xb2b2b2).into(),
            card_line: rgb(0xd9d9d9).into(),
            link: gpui::hsla(213. / 360., 1., 0.45, 1.),
            primary,
            primary_hover: hover,
            primary_active: active,
            primary_foreground: rgb(0xffffff).into(),
            primary_container: rgb(0xe8eefb).into(),
            primary_on_container: rgb(0x113e95).into(),
            ghost_hover: rgba_of(0x000000, 0.045),
            ghost_active: rgba_of(0x000000, 0.08),
            input_background: rgb(0xf2f2f2).into(),
            input_border: rgb(0xcccccc).into(),
            ring: primary.opacity(0.55),
            selection: primary.opacity(0.24),
            danger: rgb(0xc40e0e).into(),
            danger_foreground: rgb(0xffffff).into(),
            success: rgb(0x00844c).into(),
            warning: rgb(0xa85400).into(),
            critical_container: rgb(0xf9e7e7).into(),
            critical_on_container: rgb(0x890a0a).into(),
            success_container: rgb(0xe5f3ed).into(),
            success_on_container: rgb(0x005c35).into(),
            material: rgba_of(0xffffff, 0.78),
            shadow: rgba_of(0x000000, 0.1),
        }
    }

    pub fn dark(accent: Option<Hsla>) -> Self {
        let primary = accent.unwrap_or_else(|| rgb(0xbdb6ec).into());
        let (hover, active) = match accent {
            Some(_) => (primary.opacity(0.9), primary.opacity(0.8)),
            None => (rgb(0xb2aae9).into(), rgb(0xada3e8).into()),
        };
        let on_primary = match accent {
            Some(_) => rgb(0xffffff).into(),
            None => rgb(0x2c2843).into(),
        };
        Self {
            dark: true,
            window: rgb(0x1a1a1a).into(),
            background: rgb(0x262626).into(),
            foreground: rgb(0xf2f2f2).into(),
            muted_foreground: rgba_of(0xf2f2f2, 0.6),
            border: rgba_of(0xffffff, 0.08),
            popover: rgb(0x262626).into(),
            sidebar: mix(0x1a1a1a, 0x262626, 0.45),
            sidebar_foreground: rgb(0xf2f2f2).into(),
            sidebar_border: rgba_of(0xffffff, 0.08),
            list_hover: rgba_of(0xffffff, 0.06),
            list_active: rgba_of(0xf2f2f2, 0.10),
            surface_variant: rgb(0x333333).into(),
            surface_variant_line: rgb(0x595959).into(),
            secondary: rgb(0x404040).into(),
            secondary_hover: rgb(0x4d4d4d).into(),
            secondary_active: rgb(0x595959).into(),
            secondary_line: rgb(0x666666).into(),
            card_line: rgb(0x4d4d4d).into(),
            link: gpui::hsla(213. / 360., 1., 0.80, 1.),
            primary,
            primary_hover: hover,
            primary_active: active,
            primary_foreground: on_primary,
            primary_container: rgb(0x413c65).into(),
            primary_on_container: rgb(0xe3e1f7).into(),
            ghost_hover: rgba_of(0xffffff, 0.06),
            ghost_active: rgba_of(0xffffff, 0.10),
            input_background: rgb(0x333333).into(),
            input_border: rgb(0x595959).into(),
            ring: primary.opacity(0.65),
            selection: primary.opacity(0.34),
            danger: rgb(0xe69d9d).into(),
            danger_foreground: rgb(0x401c1c).into(),
            success: rgb(0x85e0ba).into(),
            warning: rgb(0xe3ba91).into(),
            critical_container: rgb(0x602929).into(),
            critical_on_container: rgb(0xf5d6d6).into(),
            success_container: rgb(0x175c3f).into(),
            success_on_container: rgb(0xccf2e2).into(),
            material: rgba_of(0x262626, 0.78),
            shadow: rgba_of(0x000000, 0.28),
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

    /// The sender / avatar colour of a Matrix ID or room ID: one of eight
    /// hues picked by the previous client's hash (`--mx-uc-1..8`).
    pub fn user_color(&self, seed: &str) -> Hsla {
        // (hue, saturation %, lightness %) for light, then dark.
        const LIGHT: [(f32, f32, f32); 8] = [
            (208., 70., 40.),
            (302., 50., 38.),
            (163., 70., 27.),
            (343., 62., 44.),
            (24., 75., 38.),
            (181., 70., 27.),
            (242., 50., 52.),
            (94., 60., 29.),
        ];
        const DARK: [(f32, f32, f32); 8] = [
            (208., 100., 75.),
            (301., 100., 80.),
            (163., 100., 70.),
            (343., 100., 75.),
            (24., 100., 70.),
            (181., 100., 60.),
            (243., 100., 80.),
            (94., 100., 80.),
        ];
        let (h, s, l) = if self.dark { DARK } else { LIGHT }[color_index(seed)];
        gpui::hsla(h / 360., s / 100., l / 100., 1.)
    }

    /// Placeholder text and other de-emphasised text inside inputs.
    pub fn placeholder(&self) -> Hsla {
        let mut color = self.muted_foreground;
        color.a *= 0.8;
        color
    }
}

/// Which of the eight user colours a Matrix ID gets: the previous client's
/// `hashCode(id) % 8` (a 32-bit hash over UTF-16 code units, then `abs`).
pub fn color_index(seed: &str) -> usize {
    let mut hash: i32 = 0;
    for unit in seed.encode_utf16() {
        hash = hash
            .wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(i32::from(unit));
    }
    (hash.unsigned_abs() % 8) as usize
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
        let violet = accent_color(Accent::Violet).unwrap();
        for theme in [Theme::light(Some(violet)), Theme::dark(Some(violet))] {
            assert_eq!(theme.primary, violet);
        }
    }

    #[test]
    fn default_accent_keeps_the_previous_clients_primary() {
        assert_eq!(Theme::light(None).primary, Hsla::from(rgb(0x1858d5)));
        assert_eq!(Theme::dark(None).primary, Hsla::from(rgb(0xbdb6ec)));
    }

    #[test]
    fn color_index_matches_the_previous_clients_hash() {
        // hashCode("@a:b") in the old client: ((h << 5) - h) + c over the code units.
        assert_eq!(color_index(""), 0);
        let mut hash: i64 = 0;
        for unit in "@ava:localhost".encode_utf16() {
            hash = ((hash << 5) - hash + i64::from(unit)) as i32 as i64;
        }
        assert_eq!(color_index("@ava:localhost"), (hash.abs() % 8) as usize);
    }

    #[test]
    fn rem_scales_with_font_scale() {
        assert_eq!(rem_size(100), gpui::px(16.));
        assert_eq!(rem_size(130), gpui::px(20.8));
        assert_eq!(rem_size(90), gpui::px(14.4));
    }

    #[test]
    fn text_contrasts_with_background() {
        for theme in [Theme::light(None), Theme::dark(None)] {
            let delta = (theme.foreground.l - theme.background.l).abs();
            assert!(delta > 0.7, "dark={} delta={delta}", theme.dark);
        }
    }
}
