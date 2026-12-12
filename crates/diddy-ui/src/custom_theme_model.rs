//! The "Custom" theme: a whole palette derived from three colours (accent,
//! background and text), as the previous client's `themePalette.ts` does
//! for its dark themes, plus the colour and slider arithmetic of the
//! settings' colour wells.
//!
//! Everything here is pure; the settings page and [`crate::theme`] only call
//! it.

use diddy_core::settings::{
    CUSTOM_ACCENT_DEFAULT, CUSTOM_BACKGROUND_DEFAULT, CUSTOM_TEXT_DEFAULT, Settings, THEME_CUSTOM,
    THEME_DARK, THEME_LIGHT, stored_color,
};

use crate::theme_data::{THEMES, ThemeDef};

const WHITE: u32 = 0xff_ff_ff;
const BLACK: u32 = 0x00_00_00;
/// Text on the panels should reach this contrast (WCAG AA for body text).
pub const MIN_TEXT_CONTRAST: f64 = 4.5;

fn channels(color: u32) -> [f64; 3] {
    [16, 8, 0].map(|shift| f64::from((color >> shift) & 0xff))
}

fn pack([r, g, b]: [f64; 3]) -> u32 {
    let byte = |value: f64| value.round().clamp(0., 255.) as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

/// Mixes `a` towards `b` by `t` (0 is `a`, 1 is `b`), channel by channel.
pub fn mix(a: u32, b: u32, t: f64) -> u32 {
    let (a, b) = (channels(a), channels(b));
    pack([0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t))
}

/// Relative luminance (WCAG): 0 for black, 1 for white.
pub fn luminance(color: u32) -> f64 {
    let [r, g, b] = channels(color).map(|value| {
        let c = value / 255.;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Contrast ratio of two colours, 1 (equal) to 21 (black on white).
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Whether text on `background` should be light. Mid-greys and darker
/// (`#777777` and below) take light text: the previous client treats its
/// custom theme as dark whatever colour is picked, and a mid grey reads
/// as dark. Lighter backgrounds take dark text, which keeps enough
/// contrast on the panels derived from them.
pub fn is_dark(background: u32) -> bool {
    luminance(background) <= 0.185
}

/// Readable text colour for something painted in `color`.
pub fn on_color(color: u32) -> u32 {
    if luminance(color) > 0.4 {
        0x14_14_14
    } else {
        WHITE
    }
}

/// `text`, moved towards white or black in 5 % steps until it reaches
/// [`MIN_TEXT_CONTRAST`] on every one of `panels`; unchanged if it does
/// already.
pub fn readable_text(text: u32, panels: &[u32], dark: bool) -> u32 {
    let target = if dark { WHITE } else { BLACK };
    (0..=20)
        .map(|step| mix(text, target, f64::from(step) * 0.05))
        .find(|candidate| {
            panels
                .iter()
                .all(|panel| contrast_ratio(*candidate, *panel) >= MIN_TEXT_CONTRAST)
        })
        .unwrap_or(target)
}

/// The 65 colour tokens of a theme (the order of [`ThemeDef::tokens`]) for a
/// background, accent and text colour. Dark backgrounds follow the previous
/// client's generator exactly; a light background mirrors it (panels step
/// towards black, the surface is lighter than the window), as the built-in
/// Light theme does. The text is moved just far enough for
/// [`MIN_TEXT_CONTRAST`] on every panel.
pub fn custom_tokens(background: u32, accent: u32, text: u32) -> ([u32; 65], bool) {
    let dark = is_dark(background);
    let step_to = if dark { WHITE } else { BLACK };
    let (surface, variant, secondary) = if dark {
        (
            mix(background, WHITE, 0.07),
            mix(background, WHITE, 0.13),
            mix(background, WHITE, 0.2),
        )
    } else {
        (
            mix(background, WHITE, 0.7),
            background,
            mix(background, WHITE, 0.7),
        )
    };
    // The text must also be readable where a panel is hovered or pressed.
    let panels: Vec<u32> = [background, surface, variant, secondary]
        .into_iter()
        .flat_map(|base| [base, mix(base, step_to, 0.11)])
        .collect();
    let text = readable_text(text, &panels, dark);
    let tone = |base: u32| {
        [
            base,
            mix(base, step_to, 0.06),
            mix(base, step_to, 0.11),
            mix(base, step_to, 0.14),
            text,
        ]
    };
    let mut tokens = [0; 65];
    let mut put = |at: usize, values: &[u32]| tokens[at..at + values.len()].copy_from_slice(values);
    put(0, &tone(background));
    put(5, &tone(surface));
    put(10, &tone(variant));
    put(
        15,
        &[
            accent,
            mix(accent, BLACK, 0.08),
            mix(accent, BLACK, 0.12),
            mix(accent, BLACK, 0.16),
            on_color(accent),
            mix(background, accent, 0.3),
            mix(background, accent, 0.35),
            mix(background, accent, 0.4),
            mix(background, accent, 0.45),
            if dark {
                mix(accent, WHITE, 0.7)
            } else {
                mix(accent, BLACK, 0.55)
            },
        ],
    );
    let [container, hover, active, line, _] = tone(secondary);
    put(
        25,
        &[
            text,
            mix(text, if dark { BLACK } else { WHITE }, 0.1),
            mix(text, if dark { BLACK } else { WHITE }, 0.15),
            mix(text, if dark { BLACK } else { WHITE }, 0.2),
            background,
            container,
            hover,
            active,
            line,
            text,
        ],
    );
    // Success, warning and critical keep the colours of the built-in theme of
    // the same brightness.
    let base = THEMES
        .iter()
        .find(|def| def.id == if dark { THEME_DARK } else { THEME_LIGHT })
        .expect("the built-in themes exist");
    tokens[35..].copy_from_slice(&base.tokens[35..]);
    (tokens, dark)
}

/// The Custom theme for the user's three colours; a stored value that is
/// not a colour falls back to the previous client's default.
pub fn custom_def(settings: &Settings) -> ThemeDef {
    let (tokens, dark) = custom_tokens(
        stored_color(&settings.custom_background, CUSTOM_BACKGROUND_DEFAULT),
        stored_color(&settings.custom_accent, CUSTOM_ACCENT_DEFAULT),
        stored_color(&settings.custom_text, CUSTOM_TEXT_DEFAULT),
    );
    ThemeDef {
        id: THEME_CUSTOM,
        name: "Custom",
        dark,
        tokens,
    }
}

/// The theme with this id: a built-in one, the Custom theme with the user's
/// colours, or the default dark theme for an unknown id (a settings file of
/// a newer version).
pub fn theme_def(settings: &Settings, id: &str) -> ThemeDef {
    if id == THEME_CUSTOM {
        return custom_def(settings);
    }
    THEMES
        .iter()
        .find(|def| def.id == id)
        .or_else(|| THEMES.iter().find(|def| def.id == THEME_DARK))
        .expect("the built-in themes exist")
        .clone()
}

/// Every theme of the picker, "Custom" last as in the previous client.
pub fn all_themes(settings: &Settings) -> Vec<ThemeDef> {
    THEMES
        .iter()
        .cloned()
        .chain(std::iter::once(custom_def(settings)))
        .collect()
}

/// Hue (degrees, 0..360), saturation and lightness (0..1) of `0xRRGGBB`.
pub fn to_hsl(color: u32) -> (f32, f32, f32) {
    let [r, g, b] = channels(color).map(|value| value as f32 / 255.);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.;
    let delta = max - min;
    if delta == 0. {
        return (0., 0., lightness);
    }
    let saturation = delta / (1. - (2. * lightness - 1.).abs());
    let hue = if max == r {
        ((g - b) / delta).rem_euclid(6.)
    } else if max == g {
        (b - r) / delta + 2.
    } else {
        (r - g) / delta + 4.
    };
    (hue * 60., saturation.clamp(0., 1.), lightness)
}

/// The colour of a hue (degrees, wraps around), saturation and lightness
/// (0..1, clamped).
pub fn from_hsl(hue: f32, saturation: f32, lightness: f32) -> u32 {
    let (saturation, lightness) = (saturation.clamp(0., 1.), lightness.clamp(0., 1.));
    let hue = hue.rem_euclid(360.);
    let chroma = (1. - (2. * lightness - 1.).abs()) * saturation;
    let x = chroma * (1. - ((hue / 60.) % 2. - 1.).abs());
    let (r, g, b) = match (hue / 60.) as u32 {
        0 => (chroma, x, 0.),
        1 => (x, chroma, 0.),
        2 => (0., chroma, x),
        3 => (0., x, chroma),
        4 => (x, 0., chroma),
        _ => (chroma, 0., x),
    };
    let m = lightness - chroma / 2.;
    pack([r + m, g + m, b + m].map(|value| f64::from(value) * 255.))
}

/// The value of a slider from `min` to `max` at `fraction` (0..1) of its
/// track, rounded to a multiple of `step` counted from `min`.
pub fn slider_value(fraction: f32, min: f32, max: f32, step: f32) -> f32 {
    let raw = min + fraction.clamp(0., 1.) * (max - min);
    if step <= 0. {
        return raw;
    }
    (min + ((raw - min) / step).round() * step).clamp(min, max)
}

/// Where `value` lies on a slider from `min` to `max`, 0..1.
pub fn slider_fraction(value: f32, min: f32, max: f32) -> f32 {
    if max <= min {
        return 0.;
    }
    ((value - min) / (max - min)).clamp(0., 1.)
}

/// How opaque the card and the lists on it are over a background for the
/// panel opacity setting in percent: the card has that opacity, the lists
/// lie on it and add a fraction that keeps the previous client's 80 % card
/// and 50 % lists (together 90 %) at the default.
pub fn panel_alphas(percent: u8) -> (f32, f32) {
    let card = f32::from(percent) / 100.;
    (card, card * 0.625)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(id: &str) -> &'static ThemeDef {
        THEMES.iter().find(|def| def.id == id).unwrap()
    }

    /// The background, surface, variant, primary and secondary tokens of the
    /// previous client's four generated themes are what [`custom_tokens`]
    /// derives from their three colours.
    #[test]
    fn dark_colours_derive_the_previous_clients_presets() {
        for (id, background, accent, text) in [
            ("red", 0x140909, 0xff4d5a, 0xf7e9e9),
            ("green", 0x07120c, 0x42e08c, 0xe8f6ee),
            ("purple", 0x0f0818, 0xb26bff, 0xefe8f9),
            ("amber", 0x130c03, 0xffa726, 0xfbefd9),
        ] {
            let (tokens, dark) = custom_tokens(background, accent, text);
            assert!(dark);
            // A channel may differ by one where the previous client rounded
            // through a different colour space.
            for (index, (got, want)) in tokens.iter().zip(&preset(id).tokens).take(35).enumerate() {
                for shift in [16, 8, 0] {
                    let (g, w) = ((got >> shift) & 0xff, (want >> shift) & 0xff);
                    assert!(
                        g.abs_diff(w) <= 2,
                        "{id} token {index}: {got:06x} {want:06x}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_default_custom_theme_is_dark_and_readable() {
        let def = custom_def(&Settings::default());
        assert_eq!(def.id, "custom");
        assert!(def.dark);
        assert_eq!(def.tokens[15], 0xff4fa3);
        assert_eq!(def.tokens[0], 0x0e0e12);
        assert_eq!(def.tokens[4], 0xf2f2f5);
    }

    #[test]
    fn text_stays_readable_on_every_panel() {
        // Poor choices: grey text on grey, light on light, text like the
        // background.
        for (background, text) in [
            (0x202020, 0x303030),
            (0x0e0e12, 0x0e0e12),
            (0xf2f2f2, 0xeeeeee),
            (0xffffff, 0xffffff),
            (0x808080, 0x888888),
            (0x000000, 0x000000),
        ] {
            let (tokens, _) = custom_tokens(background, 0xff4fa3, text);
            for panel in [0, 5, 10, 30] {
                // The text slot of the window, surface, variant and
                // secondary blocks; token 29 is the background itself.
                for shown in [4, 9, 14, 25] {
                    let ratio = contrast_ratio(tokens[shown], tokens[panel]);
                    assert!(
                        ratio >= MIN_TEXT_CONTRAST,
                        "{background:06x}/{text:06x}: token {shown} on {panel} is {ratio}"
                    );
                }
            }
        }
    }

    #[test]
    fn readable_text_is_left_alone() {
        assert_eq!(
            readable_text(0xf2f2f5, &[0x0e0e12, 0x1a1a1e], true),
            0xf2f2f5
        );
        assert_eq!(readable_text(0x111111, &[0xf2f2f2], false), 0x111111);
    }

    #[test]
    fn light_backgrounds_make_a_light_theme() {
        let (tokens, dark) = custom_tokens(0xf2f2f2, 0x1858d5, 0x000000);
        assert!(!dark);
        // The surface is lighter than the window, as in the Light theme.
        assert!(luminance(tokens[5]) > luminance(tokens[0]));
        // Hover darkens.
        assert!(luminance(tokens[1]) < luminance(tokens[0]));
        assert_eq!(&tokens[35..], &preset("light").tokens[35..]);
        let (tokens, _) = custom_tokens(0x0e0e12, 0xff4fa3, 0xf2f2f5);
        assert_eq!(&tokens[35..], &preset("dark").tokens[35..]);
    }

    #[test]
    fn text_on_an_accent_follows_its_brightness() {
        assert_eq!(on_color(0xffffff), 0x141414);
        assert_eq!(on_color(0x1858d5), 0xffffff);
        assert_eq!(on_color(0xffa726), 0x141414);
    }

    #[test]
    fn contrast_and_brightness() {
        assert!((contrast_ratio(0x000000, 0xffffff) - 21.).abs() < 0.01);
        assert!((contrast_ratio(0x777777, 0x777777) - 1.).abs() < 1e-9);
        assert!(is_dark(0x0e0e12) && is_dark(0x777777) && !is_dark(0xf2f2f2));
    }

    #[test]
    fn a_broken_stored_colour_falls_back() {
        let settings = Settings {
            custom_accent: "pink".into(),
            custom_background: "#112233".into(),
            ..Settings::default()
        };
        let def = custom_def(&settings);
        assert_eq!(def.tokens[15], 0xff4fa3);
        assert_eq!(def.tokens[0], 0x112233);
    }

    #[test]
    fn the_picker_ends_with_custom() {
        let themes = all_themes(&Settings::default());
        assert_eq!(themes.len(), THEMES.len() + 1);
        assert_eq!(themes.last().map(|def| def.id), Some("custom"));
        assert_eq!(theme_def(&Settings::default(), "custom").id, "custom");
        assert_eq!(theme_def(&Settings::default(), "butter").id, "butter");
        assert_eq!(
            theme_def(&Settings::default(), "from-the-future").id,
            "dark"
        );
    }

    #[test]
    fn hsl_round_trips() {
        for color in [
            0x000000, 0xffffff, 0xff4fa3, 0x0e0e12, 0x1858d5, 0x80ff00, 0x777777,
        ] {
            let (h, s, l) = to_hsl(color);
            let back = from_hsl(h, s, l);
            for shift in [16, 8, 0] {
                let (a, b) = ((color >> shift) & 0xff, (back >> shift) & 0xff);
                assert!(a.abs_diff(b) <= 1, "{color:06x} -> {back:06x}");
            }
        }
        assert_eq!(from_hsl(0., 1., 0.5), 0xff0000);
        assert_eq!(from_hsl(120., 1., 0.5), 0x00ff00);
        assert_eq!(from_hsl(240., 1., 0.5), 0x0000ff);
        assert_eq!(from_hsl(360., 1., 0.5), 0xff0000);
        assert_eq!(from_hsl(-120., 1., 0.5), 0x0000ff);
        assert_eq!(from_hsl(10., 5., -1.), 0x000000);
        assert_eq!(to_hsl(0x808080).1, 0.);
    }

    #[test]
    fn sliders_snap_to_their_step() {
        assert_eq!(slider_value(0., 0., 360., 5.), 0.);
        assert_eq!(slider_value(1., 0., 360., 5.), 360.);
        assert_eq!(slider_value(0.5, 0., 360., 5.), 180.);
        assert_eq!(slider_value(0.3333, 0., 360., 5.), 120.);
        assert_eq!(slider_value(0.5, 30., 100., 5.), 65.);
        assert_eq!(slider_value(-3., 30., 100., 5.), 30.);
        assert_eq!(slider_value(9., 30., 100., 5.), 100.);
        assert_eq!(slider_fraction(65., 30., 100.), 0.5);
        assert_eq!(slider_fraction(5., 30., 100.), 0.);
        assert_eq!(slider_fraction(5., 3., 3.), 0.);
    }

    #[test]
    fn the_default_opacity_is_the_previous_clients() {
        assert_eq!(panel_alphas(80), (0.8, 0.5));
        assert_eq!(panel_alphas(100).0, 1.);
        assert!(panel_alphas(30).1 < panel_alphas(30).0);
    }
}
