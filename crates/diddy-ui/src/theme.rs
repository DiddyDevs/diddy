//! Colors for light and dark mode, following the system appearance.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use diddy_core::settings::{Accent, OWN_ACCENT_DEFAULT, Settings, ThemeMode, stored_color};
use gpui::{App, Global, Hsla, Window, WindowAppearance, rgb};

use crate::background_model::AppBackground;
use crate::custom_theme_model::{contrast_ratio, mix as mix_rgb, panel_alphas, theme_def};
use crate::settings;
use crate::theme_choice_model::active_theme_id;
use crate::theme_colors;
use crate::theme_data::{THEMES, ThemeDef};
use crate::window_blur;

/// Browser-style default: 16 px is 100 % text size.
const BASE_REM_PX: f32 = 16.;

/// The Diddy brand colour (logo, marketing). Not a theme colour: the app's
/// primary colour follows the theme, see [`Theme::primary`].
pub fn brand() -> Hsla {
    rgb(0xe5517c).into()
}

/// None keeps all the colours supplied by the theme itself.
pub fn accent_color(accent: Accent, settings: &Settings) -> Option<u32> {
    Some(match accent {
        Accent::Default => return None,
        Accent::Pink => 0xe5517c,
        Accent::Blue => 0x2563eb,
        Accent::Green => 0x15803d,
        Accent::Violet => 0x7c3aed,
        Accent::Orange => 0xea580c,
        Accent::Own => stored_color(&settings.own_accent, OWN_ACCENT_DEFAULT),
    })
}

/// Presets use white. For an arbitrary colour, use the more legible ink.
pub fn accent_ink(color: u32) -> Hsla {
    rgb(
        if contrast_ratio(color, 0) > contrast_ratio(color, 0xffffff) {
            0
        } else {
            0xffffff
        },
    )
    .into()
}

/// Size of one rem for a font scale in percent. Text sizes are rem based, so
/// this scales all text; fixed pixel sizes (paddings, icons) do not change.
pub fn rem_size(font_scale: u16) -> gpui::Pixels {
    gpui::px(BASE_REM_PX * f32::from(font_scale) / 100.)
}

/// A size given in px at 100 % text size, as rem so that it follows the "Text
/// Size" setting. Use it for text sizes, line heights and the height of
/// anything a line of text has to fit in; plain `px` stays the same size.
pub const fn fs(px_at_100: f32) -> gpui::Rems {
    gpui::Rems(px_at_100 / BASE_REM_PX)
}

/// The "Text Size" setting as this window draws it, in percent.
pub fn text_scale(cx: &App) -> u16 {
    crate::phone_model::text_scale(settings::get(cx).font_scale, crate::state::on_phone(cx))
}

pub const fn ui_font() -> &'static str {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        ".SystemUIFont"
    } else {
        "Inter"
    }
}

pub const EMOJI_FONTS: [&str; 3] = ["Apple Color Emoji", "Segoe UI Emoji", "Noto Color Emoji"];

/// [`EMOJI_FONTS`] as the text system's fallback list.
pub fn emoji_fallbacks() -> gpui::FontFallbacks {
    static FALLBACKS: LazyLock<gpui::FontFallbacks> = LazyLock::new(|| {
        gpui::FontFallbacks::from_fonts(EMOJI_FONTS.iter().map(|font| (*font).to_owned()).collect())
    });
    FALLBACKS.clone()
}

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
    /// Icon buttons, menu rows and other small things inside a control's
    /// or a card's padding.
    pub const SMALL: Pixels = px(8.);
    /// Sheets and alerts.
    pub const SHEET: Pixels = px(20.);
    /// As [`CARD_INNER`], for a sheet: GPUI does not clip children to rounded corners, so one
    /// that fills an edge rounds its own.
    pub const SHEET_INNER: Pixels = px(19.);
    pub const CARD_AUTH: Pixels = px(20.);
}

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

#[derive(Clone, Debug)]
pub struct Theme {
    pub dark: bool,
    /// Folds `Background`: settings and sign-in pages, and the window around
    /// the card unless the theme has a backdrop.
    pub window: Hsla,
    /// The colour behind the card and the space rail: the theme's backdrop
    /// colour ([`crate::theme_data::backdrop`]: the Diddy and occasion themes
    /// paint glows on it), otherwise [`Theme::window`]. Translucent while the
    /// desktop shows through ([`Theme::over_desktop`]).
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
    pub(crate) has_accent: bool,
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
    /// On a phone: the fill of the cells of grouped lists, which have no outline there.
    pub cell: Option<Hsla>,
}

impl Global for Theme {}

impl Theme {
    /// The fill of a card in a dialog. On a phone that is a sheet as high above the page as a
    /// card would be, so cards on it go one step further.
    pub fn on_sheet(&self) -> Hsla {
        if self.cell.is_some() {
            self.foreground.opacity(0.06)
        } else {
            self.solid(self.card)
        }
    }

    /// Whether the desktop behind the window shows through it.
    pub fn sees_through(&self) -> bool {
        self.window_bg.a < 1.
    }

    /// `fill` for what has to cover something of ours, such as a drawer over the messages or the
    /// ring around a badge. [`Self::over_desktop`] makes the fills too translucent for it.
    pub fn solid(&self, fill: Hsla) -> Hsla {
        if self.sees_through() {
            fill.alpha(1.)
        } else {
            fill
        }
    }

    pub fn light(accent: Option<Hsla>) -> Self {
        Self::from_def(def("light"), accent)
    }

    pub fn dark(accent: Option<Hsla>) -> Self {
        Self::from_def(def("dark"), accent)
    }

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
                rgba_of(0xffffff, 0.10),
                rgba_of(0xffffff, 0.08),
                rgba_of(0x000000, 0.28),
                0.65,
                0.34,
                theme_colors::LINK_DARK,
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
                theme_colors::LINK_LIGHT,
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
            link: rgb(link).into(),
            has_accent: accent.is_some(),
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
            cell: None,
        }
    }

    /// Tooltips and other small things that float for a moment.
    pub fn shadow_1(&self) -> Vec<gpui::BoxShadow> {
        let alphas = if self.dark {
            [0.40, 0.24, 0.]
        } else {
            [0.10, 0.08, 0.]
        };
        layered_shadow(alphas, [(0., 0., 0.5), (2., 8., 0.), (0., 0., 0.)])
    }

    pub fn shadow_2(&self) -> Vec<gpui::BoxShadow> {
        let alphas = if self.dark {
            [0.45, 0.28, 0.36]
        } else {
            [0.12, 0.10, 0.14]
        };
        layered_shadow(alphas, [(0., 0., 0.5), (4., 12., 0.), (12., 32., 0.)])
    }

    pub fn shadow_3(&self) -> Vec<gpui::BoxShadow> {
        let alphas = if self.dark {
            [0.50, 0.32, 0.50]
        } else {
            [0.14, 0.14, 0.24]
        };
        layered_shadow(alphas, [(0., 0., 0.5), (10., 24., 0.), (28., 72., 0.)])
    }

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

    pub fn over_background(mut self, panel_percent: u8) -> Self {
        let (card, side_panel) = panel_alphas(panel_percent);
        self.card = self.background.opacity(card);
        self.side_panel = self.sidebar.opacity(side_panel);
        self
    }

    /// The fill behind initials in `color`. Over the desktop it has a ground of its own: a colour
    /// that is only just apart from the panels is not apart from everything behind them.
    pub fn tint(&self, color: Hsla) -> Hsla {
        let tint = color.opacity(0.18);
        if self.sees_through() {
            self.sidebar.blend(tint)
        } else {
            tint
        }
    }

    /// With the blurred desktop behind the window ([`window_blur`]): the window's colour and the
    /// panels on it let it through, as far as the text stays readable.
    pub fn over_desktop(mut self, panel_percent: u8) -> Self {
        let percent = panel_percent.max(window_blur::least_opacity(&self));
        let (window, panel) = window_blur::alphas(percent);
        self.window_bg = self.window_bg.opacity(window);
        self.card = self.background.opacity(panel);
        self.side_panel = self.sidebar.opacity(panel);
        self
    }

    /// The palette for the user's settings. `appearance` is the OS setting,
    /// used only when the mode is [`ThemeMode::System`].
    pub fn resolve(settings: &Settings, appearance: WindowAppearance) -> Self {
        let def = theme_for(settings, appearance);
        let accent = accent_color(settings.accent, settings);
        let mut theme = Self::from_def(&def, accent.map(|color| rgb(color).into()));
        if let Some(color) = accent {
            let dark = def.dark;
            theme.primary_container = rgb(mix_rgb(
                def.tokens[5],
                color,
                if dark { 0.30 } else { 0.18 },
            ))
            .into();
            let text = if dark {
                mix_rgb(color, 0xffffff, 0.78)
            } else {
                mix_rgb(color, 0, 0.45)
            };
            theme.primary_on_container = rgb(text).into();
            if settings.accent == Accent::Own {
                theme.primary_foreground = accent_ink(color);
            }
        }
        if settings.monochrome_mode {
            theme = theme.into_monochrome();
        }
        if AppBackground::from_settings(settings).is_shown() {
            theme = theme.over_background(settings.panel_opacity);
        }
        theme
    }

    pub fn user_color(&self, seed: &str) -> Hsla {
        self.nth_user_color(color_index(seed))
    }

    /// Every colour that [`Self::user_color`] can give.
    pub fn user_colors(&self) -> [Hsla; 8] {
        std::array::from_fn(|index| self.nth_user_color(index))
    }

    fn nth_user_color(&self, index: usize) -> Hsla {
        let users = if self.dark {
            theme_colors::USERS_DARK
        } else {
            theme_colors::USERS_LIGHT
        };
        let color: Hsla = rgb(users[index]).into();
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

/// Which of the eight name colours `seed` gets.
pub fn color_index(seed: &str) -> usize {
    // FNV-1a, whose low bits are then mixed with the high ones. Changing this
    // changes everybody's colour.
    let hash = seed.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    let mixed = (hash ^ (hash >> 32)).wrapping_mul(0xd6e8_feb8_6659_fd93);
    (mixed >> 61) as usize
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
    let mut theme = Theme::resolve(settings, appearance);
    if crate::state::on_phone(cx) {
        // Its pages slide over each other, so they stay opaque.
        theme = crate::phone_theme::on_phone(theme);
    } else if window_blur::wanted(settings) && window_blur::offered() {
        theme = theme.over_desktop(settings.panel_opacity);
    }
    MONOCHROME_PICTURES.store(theme.monochrome, Ordering::Relaxed);
    cx.set_global(theme);
}

/// Whether [`img`] draws in grey; follows the global [`Theme`].
static MONOCHROME_PICTURES: AtomicBool = AtomicBool::new(false);

/// Whether pictures leave their place empty, see [`rest`].
static PICTURES_REST: AtomicBool = AtomicBool::new(false);

/// While no window shows anything, pictures are not drawn, so that their
/// textures can go (`crate::hidden_window`). Everything else stays in place.
pub fn rest(rests: bool) {
    PICTURES_REST.store(rests, Ordering::Relaxed);
}

/// Whether pictures drawn without [`img`] have to leave their place empty.
pub fn pictures_rest() -> bool {
    PICTURES_REST.load(Ordering::Relaxed)
}

pub fn img(source: impl Into<gpui::ImageSource>) -> gpui::Img {
    use gpui::StyledImage as _;
    let source = if pictures_rest() {
        gpui::ImageSource::Custom(std::sync::Arc::new(|_, _| None))
    } else {
        source.into()
    };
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
/// appearance while it is open. Also hears when the compositor starts or stops
/// to blur what is behind a window, see [`window_blur::offered`].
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
    use crate::profile_model::contrast_ratio;

    #[test]
    fn name_colours_are_fixed_and_spread_over_all_eight() {
        // The same on every device and after every update.
        assert_eq!(
            color_index("@ava:example.org"),
            color_index("@ava:example.org")
        );
        let mut counts = [0; 8];
        for user in 0..8000 {
            counts[color_index(&format!("@user{user}:example.org"))] += 1;
        }
        assert!(
            counts.iter().all(|count| (800..1200).contains(count)),
            "{counts:?}"
        );
        assert!(color_index("") < 8);
    }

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
    fn accents_cover_every_theme_and_survive_the_phone_palette() {
        for def in crate::custom_theme_model::all_themes(&Settings::default()) {
            let mut s = Settings {
                theme_mode: ThemeMode::Dark,
                theme: def.id.into(),
                ..Settings::default()
            };
            for (accent, color) in [
                (Accent::Pink, 0xe5517c),
                (Accent::Blue, 0x2563eb),
                (Accent::Green, 0x15803d),
                (Accent::Violet, 0x7c3aed),
                (Accent::Orange, 0xea580c),
            ] {
                s.accent = accent;
                let theme = Theme::resolve(&s, WindowAppearance::Dark);
                let primary = Hsla::from(rgb(color));
                assert_eq!(theme.primary, primary);
                assert_eq!(theme.primary_foreground, Hsla::from(rgb(0xffffff)));
                assert_eq!(
                    theme.ring,
                    primary.opacity(if def.dark { 0.65 } else { 0.55 })
                );
                assert_eq!(
                    theme.selection,
                    primary.opacity(if def.dark { 0.34 } else { 0.24 })
                );
                let expected = mix_rgb(def.tokens[5], color, if def.dark { 0.30 } else { 0.18 });
                assert_eq!(theme.primary_container, Hsla::from(rgb(expected)));
            }
            s.accent = Accent::Own;
            for (color, ink) in [("#FAED82", 0), ("#151622", 0xffffff)] {
                s.own_accent = color.into();
                let theme = Theme::resolve(&s, WindowAppearance::Light);
                let phone = crate::phone_theme::on_phone(theme.clone());
                assert_eq!(theme.primary_foreground, Hsla::from(rgb(ink)));
                assert_eq!(phone.primary_foreground, theme.primary_foreground);
                assert_eq!(phone.primary_on_container, theme.primary_on_container);
            }
            s.monochrome_mode = true;
            assert_eq!(Theme::resolve(&s, WindowAppearance::Dark).primary.s, 0.);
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
    fn default_accent_is_the_themes_primary() {
        let primary = |colors: [u32; 65]| Hsla::from(rgb(colors[15]));
        assert_eq!(Theme::light(None).primary, primary(theme_colors::LIGHT));
        assert_eq!(Theme::dark(None).primary, primary(theme_colors::DARK));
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
    fn the_desktop_shows_through_the_window_and_its_panels_only() {
        let plain = Theme::dark(None);
        assert!(!plain.sees_through());
        assert_eq!(plain.solid(plain.card.opacity(0.5)).a, 0.5);
        let through = Theme::dark(None).over_desktop(80);
        assert!(through.sees_through());
        for fill in [through.window_bg, through.card, through.side_panel] {
            assert!(fill.a > 0. && fill.a < 1.);
            assert_eq!(through.solid(fill).a, 1.);
        }
        assert_eq!(through.on_sheet(), plain.background);
        // Menus, dialogs, the settings and the sign-in stay as they are.
        assert_eq!(through.window, plain.window);
        assert_eq!(through.background, plain.background);
        assert_eq!(through.menu, plain.menu);
        // A fully opaque window needs no blur.
        let solid = Theme::dark(None).over_desktop(100);
        assert!(!solid.sees_through());
        assert_eq!(solid.card, plain.background);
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
        let variant = Hsla::from(rgb(theme_colors::DARK[10]));
        assert_eq!(dark.material, variant.opacity(0.78));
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
    fn text_is_readable_in_every_built_in_theme() {
        let mut low = Vec::new();
        for def in &THEMES {
            let theme = Theme::from_def(def, None);
            // The Diddy and Christmas reds are the brand's and the season's, written by
            // hand: white on them and they on their dark panels stay below 4.5 (3.1 and 3.7
            // at worst). Large and bold text still reads at 3.
            let red = ["diddy", "christmas"].contains(&def.id);
            let mut check = |what: &str, text: Hsla, ground: Hsla| {
                let ratio = contrast_ratio(ground.blend(text), ground);
                let least = if red && what.starts_with("accent") {
                    3.
                } else {
                    4.5
                };
                if ratio < least {
                    low.push(format!("{} {what}: {ratio:.2}", def.id));
                }
            };
            let pages = [
                theme.window,
                theme.background,
                theme.sidebar,
                theme.surface_variant,
            ];
            for page in pages {
                check("text", theme.foreground, page);
                check("link", theme.link, page);
                check("accent", theme.primary, page);
                check("success", theme.success, page);
                check("warning", theme.warning, page);
                check("critical", theme.danger, page);
                for seed in ["a", "b", "c", "d", "e", "f", "g", "h"] {
                    check("name", theme.user_color(seed), page);
                }
            }
            for page in [theme.window, theme.background, theme.sidebar] {
                check("muted text", theme.muted_foreground, page);
            }
            check(
                "chip",
                theme.surface_variant_on,
                theme.surface_variant_active,
            );
            for fill in [
                theme.secondary,
                theme.secondary_hover,
                theme.secondary_active,
            ] {
                check("secondary button", theme.foreground, fill);
            }
            for fill in [theme.primary, theme.primary_hover, theme.primary_active] {
                check("accent button", theme.primary_foreground, fill);
            }
            check("danger button", theme.danger_foreground, theme.danger);
            check(
                "tinted",
                theme.primary_on_container,
                theme.primary_container,
            );
            check(
                "success box",
                theme.success_on_container,
                theme.success_container,
            );
            check(
                "warning box",
                theme.warning_on_container,
                theme.warning_container,
            );
            check(
                "critical box",
                theme.critical_on_container,
                theme.critical_container,
            );
        }
        assert!(low.is_empty(), "{low:#?}");
    }

    #[test]
    fn hover_and_pressed_can_be_told_apart() {
        for def in &THEMES {
            // Background, surface, surface variant, accent and secondary, plain and contained.
            for at in [0, 5, 10, 15, 20, 30] {
                let [fill, hover, active] = [0, 1, 2].map(|i| def.tokens[at + i]);
                assert!(fill != hover && hover != active, "{} token {at}", def.id);
            }
        }
    }
}
