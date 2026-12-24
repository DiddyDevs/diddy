//! Diddy's palette for a page: its light or dark theme after the browser's.
//! The same names as `diddy_ui::theme`, which the shared components use; that
//! one cannot be built here because it reads the desktop client's settings.

use gpui::{App, Global, Hsla, Window, WindowAppearance, rgb};

use crate::theme_data::{THEMES, ThemeDef};

/// A size given in px at 100 % text size, as rem.
pub const fn fs(px_at_100: f32) -> gpui::Rems {
    gpui::Rems(px_at_100 / 16.)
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
    pub menu: Hsla,
    /// Folds `Warning.Container` / `OnContainer`.
    pub warning_container: Hsla,
    pub warning_on_container: Hsla,
    /// `ContainerLine` of the success, warning and critical containers.
    pub success_line: Hsla,
    pub warning_line: Hsla,
    pub critical_line: Hsla,
}

impl Global for Theme {}

impl Theme {
    pub fn from_def(def: &ThemeDef) -> Self {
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

        let primary = t(PRIMARY);
        let (primary_hover, primary_active) = (t(PRIMARY + 1), t(PRIMARY + 2));
        let primary_foreground = t(PRIMARY + 4);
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

/// The definition of the theme with this id.
fn def(id: &str) -> &'static ThemeDef {
    THEMES.iter().find(|def| def.id == id).unwrap_or(&THEMES[0])
}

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

pub fn img(source: impl Into<gpui::ImageSource>) -> gpui::Img {
    gpui::img(source)
}

fn apply(appearance: WindowAppearance, cx: &mut App) {
    let dark = matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    cx.set_global(Theme::from_def(def(if dark { "dark" } else { "light" })));
}

/// Follows the browser's light or dark mode, from now on.
pub fn follow(window: &mut Window, cx: &mut App) {
    apply(window.appearance(), cx);
    window
        .observe_window_appearance(|window, cx| {
            apply(window.appearance(), cx);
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
