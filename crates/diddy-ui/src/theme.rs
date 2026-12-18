//! Colors for light and dark mode, following the system appearance.

use std::sync::atomic::{AtomicBool, Ordering};

use diddy_core::settings::{Settings, ThemeMode};
use gpui::{App, Global, Hsla, Window, WindowAppearance, rgb};

use crate::background_model::AppBackground;
use crate::custom_theme_model::{panel_alphas, theme_def};
use crate::settings;
use crate::theme_choice_model::active_theme_id;
use crate::theme_data::{THEMES, ThemeDef};

/// Browser-style default: 16 px is 100 % text size.
const BASE_REM_PX: f32 = 16.;

/// The Diddy brand colour (logo, marketing). Not a theme colour: the app's
/// primary colour follows the theme, see [`Theme::primary`].
pub fn brand() -> Hsla {
    rgb(0xe5517c).into()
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

/// Colour emoji fonts to fall back to, like the end of the previous client's font
/// stack. Missing ones are skipped, so each platform finds its own.
pub const EMOJI_FONTS: [&str; 3] = ["Apple Color Emoji", "Segoe UI Emoji", "Noto Color Emoji"];

/// [`EMOJI_FONTS`] as the text system's fallback list.
pub fn emoji_fallbacks() -> gpui::FontFallbacks {
    gpui::FontFallbacks::from_fonts(EMOJI_FONTS.iter().map(|font| (*font).to_owned()).collect())
}

/// Radii of the previous client (`--diddy-radius-*` in its `index.css`).
pub mod radius {
    use gpui::{Pixels, px};

    /// Cards and dialogs.
    pub const CARD: Pixels = px(18.);
    /// The card's radius inside its 1 px border: what the card's edge children
    /// round their corners with, so the corners stay concentric.
    pub const CARD_INNER: Pixels = px(17.);
    /// Panels.
    pub const PANEL: Pixels = px(16.);
    /// List rows and rail buttons.
    pub const ROW: Pixels = px(12.);
    /// Buttons and inputs.
    pub const CONTROL: Pixels = px(10.);
    /// Sheets and alerts.
    pub const SHEET: Pixels = px(20.);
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
    /// Folds `Background`: settings and sign-in pages, and the window around
    /// the card unless the theme has a backdrop.
    pub window: Hsla,
    /// The colour behind the card and the space rail: the theme's backdrop
    /// colour ([`crate::theme_data::backdrop`]: the Diddy and occasion themes
    /// paint glows on it), otherwise [`Theme::window`].
    pub window_bg: Hsla,
    /// Folds `Background.ContainerActive`: the dots on [`Theme::window`]
    /// behind the sign-in and loading pages.
    pub window_dot: Hsla,
    /// The id of the theme, to find its backdrop.
    pub id: &'static str,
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
    /// Fill of the main card: [`Theme::background`], translucent while a
    /// background is drawn behind the app ([`Theme::over_background`]).
    pub card: Hsla,
    /// Fill of the room and member lists on the card: [`Theme::sidebar`],
    /// translucent while a background is drawn behind the app.
    pub side_panel: Hsla,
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
    /// `SurfaceVariant.ContainerActive` (spoiler boxes).
    pub surface_variant_active: Hsla,
    /// `SurfaceVariant.OnContainer` (text on code chips and mention pills).
    pub surface_variant_on: Hsla,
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
    /// Floating material (call bar, call cards): `--diddy-material`,
    /// `SurfaceVariant` at 78 % in dark themes and `Surface` in light ones.
    pub material: Hsla,
    /// Shadow of the main card and menus (`--diddy-shadow-2`).
    pub shadow: Hsla,
    /// Edge of floating material such as menus (`--diddy-rim`).
    pub rim: Hsla,
    /// Fill of menus and popovers: the previous client's `--diddy-material`
    /// (`SurfaceVariant` at 78 % in dark themes, `Surface` in light ones)
    /// over the card. Opaque, because GPUI cannot blur what is behind it.
    pub menu: Hsla,
    /// Folds `Warning.Container` / `OnContainer`.
    pub warning_container: Hsla,
    pub warning_on_container: Hsla,
    /// `ContainerLine` of the success, warning and critical containers.
    pub success_line: Hsla,
    pub warning_line: Hsla,
    pub critical_line: Hsla,
    /// Monochrome Mode: every colour above is grey, and so are pictures
    /// (see [`img`]).
    pub monochrome: bool,
}

impl Global for Theme {}

impl Theme {
    /// The previous client's default light theme.
    pub fn light(accent: Option<Hsla>) -> Self {
        Self::from_def(def("light"), accent)
    }

    /// The previous client's default dark theme.
    pub fn dark(accent: Option<Hsla>) -> Self {
        Self::from_def(def("dark"), accent)
    }

    /// Builds the palette of one of the previous client's themes from its
    /// folds colour tokens ([`ThemeDef::tokens`]); what folds derives per kind
    /// (hover fills, hairlines, shadows) follows `index.css`. `accent`
    /// replaces the primary colour.
    pub fn from_def(def: &ThemeDef, accent: Option<Hsla>) -> Self {
        let t = |index: usize| -> Hsla { rgb(def.tokens[index]).into() };
        let dark = def.dark;
        // Token groups in the order of folds' contract.
        const BACKGROUND: usize = 0;
        const SURFACE: usize = 5;
        const VARIANT: usize = 10;
        const PRIMARY: usize = 15;
        const SECONDARY: usize = 25;
        const SUCCESS: usize = 35;
        const WARNING: usize = 45;
        const CRITICAL: usize = 55;

        let primary = accent.unwrap_or_else(|| t(PRIMARY));
        let (primary_hover, primary_active) = match accent {
            Some(_) => (primary.opacity(0.9), primary.opacity(0.8)),
            None => (t(PRIMARY + 1), t(PRIMARY + 2)),
        };
        let primary_foreground = match accent {
            Some(_) => rgb(0xffffff).into(),
            None => t(PRIMARY + 4),
        };
        // `--diddy-*` tokens that only depend on the kind of theme.
        let (ink, hover, active, list_active, border, shadow, ring, selection, link) = if dark {
            (
                0xffffff,
                0.06,
                0.10,
                rgba_of(0xf2f2f2, 0.10),
                rgba_of(0xffffff, 0.08),
                rgba_of(0x000000, 0.28),
                0.65,
                0.34,
                gpui::hsla(213. / 360., 1., 0.80, 1.),
            )
        } else {
            (
                0x000000,
                0.045,
                0.08,
                rgba_of(0x000000, 0.06),
                rgba_of(0x000000, 0.09),
                rgba_of(0x000000, 0.1),
                0.55,
                0.24,
                gpui::hsla(213. / 360., 1., 0.45, 1.),
            )
        };
        let window = def.tokens[BACKGROUND];
        let background = def.tokens[SURFACE];
        let window_bg = crate::theme_data::backdrop(def.id)
            .map_or_else(|| t(BACKGROUND), |backdrop| rgb(backdrop.window).into());
        Self {
            dark,
            id: def.id,
            window: t(BACKGROUND),
            window_bg,
            window_dot: t(BACKGROUND + 2),
            background: t(SURFACE),
            foreground: t(SURFACE + 4),
            muted_foreground: t(SURFACE + 4).opacity(0.6),
            border,
            popover: t(SURFACE),
            sidebar: mix(window, background, 0.45),
            card: t(SURFACE),
            side_panel: mix(window, background, 0.45),
            sidebar_foreground: t(SURFACE + 4),
            sidebar_border: border,
            list_hover: rgba_of(ink, hover),
            list_active,
            surface_variant: t(VARIANT),
            surface_variant_line: t(VARIANT + 3),
            surface_variant_active: t(VARIANT + 2),
            surface_variant_on: t(VARIANT + 4),
            secondary: t(SECONDARY + 5),
            secondary_hover: t(SECONDARY + 6),
            secondary_active: t(SECONDARY + 7),
            secondary_line: t(SECONDARY + 8),
            card_line: t(SURFACE + 3),
            link,
            primary,
            primary_hover,
            primary_active,
            primary_foreground,
            primary_container: t(PRIMARY + 5),
            primary_on_container: t(PRIMARY + 9),
            ghost_hover: rgba_of(ink, hover),
            ghost_active: rgba_of(ink, active),
            input_background: t(VARIANT),
            input_border: t(VARIANT + 3),
            ring: primary.opacity(ring),
            selection: primary.opacity(selection),
            danger: t(CRITICAL),
            danger_foreground: t(CRITICAL + 4),
            success: t(SUCCESS),
            warning: t(WARNING),
            critical_container: t(CRITICAL + 5),
            critical_on_container: t(CRITICAL + 9),
            success_container: t(SUCCESS + 5),
            success_on_container: t(SUCCESS + 9),
            material: t(if dark { VARIANT } else { SURFACE }).opacity(0.78),
            shadow,
            rim: rgba_of(ink, 0.1),
            menu: if dark {
                mix(background, def.tokens[VARIANT], 0.78)
            } else {
                t(SURFACE)
            },
            warning_container: t(WARNING + 5),
            warning_on_container: t(WARNING + 9),
            success_line: t(SUCCESS + 8),
            warning_line: t(WARNING + 8),
            critical_line: t(CRITICAL + 8),
            monochrome: false,
        }
    }

    /// The previous client's `--diddy-shadow-2` (menus, popovers and the main
    /// card): a hairline ring, a near and a far shadow (dark alphas
    /// .45/.28/.36, light .12/.10/.14).
    pub fn shadow_2(&self) -> Vec<gpui::BoxShadow> {
        let alphas = if self.dark {
            [0.45, 0.28, 0.36]
        } else {
            [0.12, 0.10, 0.14]
        };
        layered_shadow(alphas, [(0., 0., 0.5), (4., 12., 0.), (12., 32., 0.)])
    }

    /// The previous client's `--diddy-shadow-3` (sheets and alerts): like
    /// [`Theme::shadow_2`] but deeper (dark alphas .50/.32/.50, light
    /// .14/.14/.24).
    pub fn shadow_3(&self) -> Vec<gpui::BoxShadow> {
        let alphas = if self.dark {
            [0.50, 0.32, 0.50]
        } else {
            [0.14, 0.14, 0.24]
        };
        layered_shadow(alphas, [(0., 0., 0.5), (10., 24., 0.), (28., 72., 0.)])
    }

    /// The same palette in grey, like the previous client's Monochrome Mode
    /// (`filter: grayscale(1)` on the whole page): hue and saturation go,
    /// lightness and transparency stay.
    pub fn into_monochrome(mut self) -> Self {
        for color in [
            &mut self.window,
            &mut self.window_bg,
            &mut self.window_dot,
            &mut self.background,
            &mut self.foreground,
            &mut self.muted_foreground,
            &mut self.border,
            &mut self.popover,
            &mut self.sidebar,
            &mut self.card,
            &mut self.side_panel,
            &mut self.sidebar_foreground,
            &mut self.sidebar_border,
            &mut self.list_hover,
            &mut self.list_active,
            &mut self.surface_variant,
            &mut self.surface_variant_line,
            &mut self.surface_variant_active,
            &mut self.surface_variant_on,
            &mut self.secondary,
            &mut self.secondary_hover,
            &mut self.secondary_active,
            &mut self.secondary_line,
            &mut self.card_line,
            &mut self.link,
            &mut self.primary,
            &mut self.primary_hover,
            &mut self.primary_active,
            &mut self.primary_foreground,
            &mut self.primary_container,
            &mut self.primary_on_container,
            &mut self.ghost_hover,
            &mut self.ghost_active,
            &mut self.input_background,
            &mut self.input_border,
            &mut self.ring,
            &mut self.selection,
            &mut self.danger,
            &mut self.danger_foreground,
            &mut self.success,
            &mut self.warning,
            &mut self.critical_container,
            &mut self.critical_on_container,
            &mut self.success_container,
            &mut self.success_on_container,
            &mut self.material,
            &mut self.shadow,
            &mut self.rim,
            &mut self.menu,
            &mut self.warning_container,
            &mut self.warning_on_container,
            &mut self.success_line,
            &mut self.warning_line,
            &mut self.critical_line,
        ] {
            *color = color.grayscale();
        }
        self.monochrome = true;
        self
    }

    /// The card and the lists on it let a background behind the app show
    /// through, like the previous client's translucent panels. `panel_percent`
    /// is the "Panel opacity" setting.
    pub fn over_background(mut self, panel_percent: u8) -> Self {
        let (card, side_panel) = panel_alphas(panel_percent);
        self.card = self.background.opacity(card);
        self.side_panel = self.sidebar.opacity(side_panel);
        self
    }

    /// The palette for the user's settings. `appearance` is the OS setting,
    /// used only when the mode is [`ThemeMode::System`].
    pub fn resolve(settings: &Settings, appearance: WindowAppearance) -> Self {
        let mut theme = Self::from_def(&theme_for(settings, appearance), None);
        if settings.monochrome_mode {
            theme = theme.into_monochrome();
        }
        if app_background(settings).is_shown() {
            theme = theme.over_background(settings.panel_opacity);
        }
        theme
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
        let color = gpui::hsla(h / 360., s / 100., l / 100., 1.);
        if self.monochrome {
            color.grayscale()
        } else {
            color
        }
    }

    /// Placeholder text and other de-emphasised text inside inputs.
    pub fn placeholder(&self) -> Hsla {
        let mut color = self.muted_foreground;
        color.a *= 0.8;
        color
    }
}

/// Black shadows, one per `(y offset, blur, spread)` with its alpha.
fn layered_shadow(alphas: [f32; 3], layers: [(f32, f32, f32); 3]) -> Vec<gpui::BoxShadow> {
    alphas
        .into_iter()
        .zip(layers)
        .map(|(alpha, (y, blur, spread))| gpui::BoxShadow {
            color: rgba_of(0x000000, alpha),
            offset: gpui::point(gpui::px(0.), gpui::px(y)),
            blur_radius: gpui::px(blur),
            spread_radius: gpui::px(spread),
            inset: false,
        })
        .collect()
}

/// The definition of the theme with this id; the default dark theme for
/// unknown ids (a settings file of a newer version).
pub fn def(id: &str) -> &'static ThemeDef {
    THEMES.iter().find(|def| def.id == id).unwrap_or_else(|| {
        THEMES
            .iter()
            .find(|def| def.id == diddy_core::settings::THEME_DARK)
            .expect("the dark theme exists")
    })
}

/// The theme the settings ask for: with "Match System Appearance" the light
/// or dark theme of the operating system's appearance, otherwise the chosen
/// one.
pub fn theme_for(settings: &Settings, appearance: WindowAppearance) -> ThemeDef {
    let system_dark = is_dark(ThemeMode::System, appearance);
    theme_def(settings, active_theme_id(settings, system_dark))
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

/// What the settings draw behind the app.
pub fn app_background(settings: &Settings) -> AppBackground {
    AppBackground::from_settings(settings)
}

/// Rebuilds the global palette. Windows must be redrawn afterwards.
pub fn apply(appearance: WindowAppearance, settings: &Settings, cx: &mut App) {
    let theme = Theme::resolve(settings, appearance);
    MONOCHROME_PICTURES.store(theme.monochrome, Ordering::Relaxed);
    cx.set_global(theme);
}

/// Whether [`img`] draws in grey; follows the global [`Theme`].
static MONOCHROME_PICTURES: AtomicBool = AtomicBool::new(false);

/// GPUI's `img`, in grey while Monochrome Mode is on. Every picture of the
/// app goes through it, as the previous client greyed the whole page.
pub fn img(source: impl Into<gpui::ImageSource>) -> gpui::Img {
    use gpui::StyledImage as _;
    gpui::img(source).grayscale(MONOCHROME_PICTURES.load(Ordering::Relaxed))
}

/// Whether pictures drawn without [`img`] have to be grey too.
pub fn monochrome_pictures() -> bool {
    MONOCHROME_PICTURES.load(Ordering::Relaxed)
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

    /// The theme follows the system while the window is open: the same settings give the
    /// choice of the new appearance each time the system switches.
    #[test]
    fn the_theme_follows_the_system_when_it_switches() {
        let settings = Settings {
            theme_mode: ThemeMode::System,
            light_theme: "easter".into(),
            dark_theme: "butter".into(),
            theme: "diddy".into(),
            ..Settings::default()
        };
        for (appearance, id) in [
            (WindowAppearance::Light, "easter"),
            (WindowAppearance::Dark, "butter"),
            (WindowAppearance::VibrantLight, "easter"),
            (WindowAppearance::VibrantDark, "butter"),
            (WindowAppearance::Light, "easter"),
        ] {
            assert_eq!(theme_for(&settings, appearance).id, id);
            assert_eq!(Theme::resolve(&settings, appearance).id, id);
        }
        // A fixed theme ignores the system.
        let fixed = Settings {
            theme_mode: ThemeMode::Dark,
            ..settings
        };
        assert_eq!(theme_for(&fixed, WindowAppearance::Light).id, "diddy");
    }

    #[test]
    fn forced_modes_ignore_appearance() {
        assert!(is_dark(ThemeMode::Dark, WindowAppearance::Light));
        assert!(!is_dark(ThemeMode::Light, WindowAppearance::VibrantDark));
    }

    #[test]
    fn accent_applies_to_primary_colours() {
        let violet = Hsla::from(rgb(0x7c3aed));
        for theme in [Theme::light(Some(violet)), Theme::dark(Some(violet))] {
            assert_eq!(theme.primary, violet);
        }
    }

    #[test]
    fn the_custom_theme_uses_the_chosen_colours() {
        let mut settings = Settings {
            theme_mode: ThemeMode::Dark,
            theme: "custom".into(),
            custom_accent: "#12AB34".into(),
            custom_background: "#101820".into(),
            custom_text: "#EEEEEE".into(),
            ..Settings::default()
        };
        let theme = Theme::resolve(&settings, WindowAppearance::Dark);
        assert_eq!(theme.id, "custom");
        assert!(theme.dark);
        assert_eq!(theme.primary, Hsla::from(rgb(0x12ab34)));
        assert_eq!(theme.window, Hsla::from(rgb(0x101820)));
        assert_eq!(theme.foreground, Hsla::from(rgb(0xeeeeee)));
        // Match System Appearance picks it as well.
        settings.theme_mode = ThemeMode::System;
        settings.dark_theme = "custom".into();
        let theme = Theme::resolve(&settings, WindowAppearance::Dark);
        assert_eq!(theme.primary, Hsla::from(rgb(0x12ab34)));
        // Another theme is not touched by the custom colours.
        settings.dark_theme = "dark".into();
        assert_eq!(
            Theme::resolve(&settings, WindowAppearance::Dark).primary,
            Theme::dark(None).primary
        );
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
    fn monochrome_mode_greys_the_palette_and_user_colours() {
        let colourful = Theme::dark(None);
        let grey = Theme::dark(None).into_monochrome();
        assert!(grey.monochrome && !colourful.monochrome);
        assert!(colourful.primary.s > 0.);
        assert_eq!(grey.primary.s, 0.);
        assert_eq!(grey.primary.l, colourful.primary.l);
        assert_eq!(grey.danger.s, 0.);
        assert_eq!(grey.user_color("@ava:x").s, 0.);
        assert!(colourful.user_color("@ava:x").s > 0.);
    }

    #[test]
    fn a_background_makes_the_card_and_lists_translucent() {
        let plain = Theme::dark(None);
        assert_eq!(plain.card, plain.background);
        assert_eq!(plain.side_panel, plain.sidebar);
        let over = Theme::dark(None).over_background(80);
        assert_eq!(over.card, plain.background.opacity(0.8));
        assert_eq!(over.side_panel, plain.sidebar.opacity(0.5));
        // The panel opacity setting changes the card.
        let solid = Theme::dark(None).over_background(100);
        assert_eq!(solid.card, plain.background.opacity(1.));
        // Everything else stays as it is.
        assert_eq!(over.background, plain.background);
        assert_eq!(over.menu, plain.menu);

        let mut settings = Settings::default();
        let resolved = Theme::resolve(&settings, WindowAppearance::Dark);
        assert_eq!(resolved.card, resolved.background);
        settings.gradient_background = true;
        assert!(Theme::resolve(&settings, WindowAppearance::Dark).card.a < 1.);
        // A video shows through the same panels as a picture.
        settings.gradient_background = false;
        settings.background_file = Some("/a/clip.mp4".into());
        assert!(Theme::resolve(&settings, WindowAppearance::Dark).card.a < 1.);
        settings.background_file = Some("/a/wall.png".into());
        assert!(
            Theme::resolve(&settings, WindowAppearance::Dark)
                .side_panel
                .a
                < 1.
        );
    }

    #[test]
    fn rem_scales_with_font_scale() {
        assert_eq!(rem_size(100), gpui::px(16.));
        assert_eq!(rem_size(130), gpui::px(20.8));
        assert_eq!(rem_size(90), gpui::px(14.4));
    }

    #[test]
    fn dark_themes_use_the_variant_material() {
        let dark = Theme::dark(None);
        assert_eq!(dark.material, Hsla::from(rgb(0x333333)).opacity(0.78));
        let light = Theme::light(None);
        assert_eq!(light.material, Hsla::from(rgb(0xffffff)).opacity(0.78));
    }

    #[test]
    fn backdrop_themes_have_their_window_colour() {
        assert_eq!(
            Theme::from_def(def("diddy"), None).window_bg,
            Hsla::from(rgb(0x140916))
        );
        assert_eq!(
            Theme::from_def(def("christmas"), None).window_bg,
            Hsla::from(rgb(0x12070a))
        );
        let dark = Theme::dark(None);
        assert_eq!(dark.window_bg, dark.window);
    }

    #[test]
    fn card_shadow_is_layered() {
        let shadows = Theme::dark(None).shadow_2();
        assert_eq!(shadows.len(), 3);
        assert_eq!(shadows[0].spread_radius, gpui::px(0.5));
        assert_eq!(shadows[2].blur_radius, gpui::px(32.));
        assert!(Theme::light(None).shadow_2()[2].color.a < shadows[2].color.a);
    }

    #[test]
    fn text_contrasts_with_background() {
        for theme in [Theme::light(None), Theme::dark(None)] {
            let delta = (theme.foreground.l - theme.background.l).abs();
            assert!(delta > 0.7, "dark={} delta={delta}", theme.dark);
        }
    }
}
