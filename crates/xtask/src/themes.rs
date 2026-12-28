//! `cargo xtask themes [--check]`: makes the colours of the built-in themes in
//! `crates/diddy-ui/src/theme_colors.rs` from the few choices below.
//!
//! A theme is a background tint, a text colour, an accent and one of a handful of lightness
//! ladders. The status colours, the steps for hover, pressed and lines, and the containers are
//! the same for every theme. Everything is computed in OKLCH, where equal steps of lightness
//! look equally large; chroma gives way where sRGB has no such colour, and a colour that is
//! written or written on moves in lightness until it has [`CONTRAST`].
//!
//! Diddy, Halloween, Christmas and New Year are written by hand in `theme_data.rs`.

use std::{fmt::Write as _, fs, path::Path};

use anyhow::{Context as _, Result, ensure};

const FILE: &str = "crates/diddy-ui/src/theme_colors.rs";

/// WCAG AA for body text, with room for the rounding to 8 bits.
const CONTRAST: f64 = 4.55;

/// Lightness, chroma and hue.
type Lch = (f64, f64, f64);

/// The lightness of the four layers of a theme.
struct Ladder {
    dark: bool,
    window: f64,
    surface: f64,
    variant: f64,
    secondary: f64,
}

const fn ladder(dark: bool, [window, surface, variant, secondary]: [f64; 4]) -> Ladder {
    Ladder {
        dark,
        window,
        surface,
        variant,
        secondary,
    }
}

/// Dark grey.
const DIM: Ladder = ladder(true, [0.228, 0.270, 0.320, 0.365]);
/// Almost black, so that a tint reads as a colour.
const NIGHT: Ladder = ladder(true, [0.158, 0.222, 0.272, 0.322]);
/// Black where the messages are; the rest lies above it.
const BLACK_PAGE: Ladder = ladder(true, [0.182, 0.0, 0.168, 0.148]);
/// White.
const PAPER: Ladder = ladder(false, [0.964, 1.0, 0.933, 0.906]);
/// Grey all over.
const GREY: Ladder = ladder(false, [0.894, 0.936, 0.899, 0.861]);
/// Pale, in the theme's tint.
const PASTEL: Ladder = ladder(false, [0.924, 0.984, 0.949, 0.896]);

struct Theme {
    name: &'static str,
    ladder: Ladder,
    /// Chroma and hue of the layers.
    tint: (f64, f64),
    text: Lch,
    accent: Lch,
}

#[rustfmt::skip]
const THEMES: [Theme; 11] = [
    Theme { name: "LIGHT", ladder: PAPER, tint: (0.004, 260.), text: (0.17, 0.008, 260.), accent: (0.50, 0.19, 258.) },
    Theme { name: "SILVER", ladder: GREY, tint: (0.006, 245.), text: (0.15, 0.008, 245.), accent: (0.42, 0.14, 255.) },
    Theme { name: "DARK", ladder: DIM, tint: (0.005, 285.), text: (0.955, 0.004, 285.), accent: (0.79, 0.085, 298.) },
    Theme { name: "BUTTER", ladder: DIM, tint: (0.016, 88.), text: (0.962, 0.042, 96.), accent: (0.80, 0.080, 286.) },
    Theme { name: "RED", ladder: NIGHT, tint: (0.024, 18.), text: (0.945, 0.014, 18.), accent: (0.67, 0.20, 18.) },
    Theme { name: "GREEN", ladder: NIGHT, tint: (0.022, 158.), text: (0.955, 0.018, 158.), accent: (0.80, 0.17, 153.) },
    Theme { name: "PURPLE", ladder: NIGHT, tint: (0.030, 302.), text: (0.945, 0.018, 302.), accent: (0.68, 0.19, 304.) },
    Theme { name: "AMBER", ladder: NIGHT, tint: (0.022, 72.), text: (0.955, 0.026, 80.), accent: (0.80, 0.15, 68.) },
    Theme { name: "DAAARK", ladder: BLACK_PAGE, tint: (0.005, 265.), text: (0.968, 0.003, 265.), accent: (0.57, 0.20, 265.) },
    Theme { name: "VALENTINE", ladder: PASTEL, tint: (0.024, 355.), text: (0.17, 0.045, 355.), accent: (0.52, 0.20, 3.) },
    Theme { name: "EASTER", ladder: PASTEL, tint: (0.023, 128.), text: (0.17, 0.045, 138.), accent: (0.49, 0.19, 295.) },
];

/// Hover, pressed and line, as lightness steps from their fill.
const DARK_STEPS: [f64; 3] = [0.038, 0.072, 0.108];
const LIGHT_STEPS: [f64; 3] = [-0.032, -0.062, -0.092];
/// The same for a fill in a strong colour (and the text colour), which goes darker in both.
const STRONG_STEPS: [f64; 3] = [-0.028, -0.050, -0.072];
/// Black cannot be told from the steps just above it.
const DARKEST_STEP_BASE: f64 = 0.11;

/// Success, warning and critical: the hue, then chroma and lightness in dark and light themes.
const STATUS: [(f64, Lch, Lch); 3] = [
    (156., (0.81, 0.130, 0.), (0.50, 0.115, 0.)),
    (64., (0.82, 0.115, 0.), (0.50, 0.115, 0.)),
    (23., (0.75, 0.135, 0.), (0.48, 0.175, 0.)),
];

/// The hues of the names of people.
const USER_HUES: [f64; 8] = [248., 322., 170., 8., 52., 208., 286., 122.];
const LINK_HUE: f64 = 240.;

fn linear(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn gamma(value: f64) -> f64 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1. / 2.4) - 0.055
    }
}

/// Linear sRGB of OKLCH (Björn Ottosson's matrices).
fn linear_rgb((l, c, h): Lch) -> [f64; 3] {
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let long = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let medium = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let short = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
        -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
        -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_701_0 * short,
    ]
}

/// `0xRRGGBB`, with as much of the chroma as sRGB has at that lightness and hue.
fn hex((l, mut c, h): Lch) -> u32 {
    let l = l.clamp(0., 1.);
    loop {
        let rgb = linear_rgb((l, c, h));
        if c <= 0. || rgb.iter().all(|v| (-0.0005..=1.0005).contains(v)) {
            return rgb.iter().fold(0, |out, v| {
                (out << 8) | (gamma(v.clamp(0., 1.)) * 255.).round() as u32
            });
        }
        c -= 0.002;
    }
}

fn luminance(color: u32) -> f64 {
    let [r, g, b] = [16, 8, 0].map(|shift| linear(f64::from((color >> shift) & 0xff) / 255.));
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color`, moved in lightness by `step` until `fits` says so.
fn fit(mut color: Lch, step: f64, fits: impl Fn(Lch) -> bool) -> Lch {
    while !fits(color) && (0. ..=1.).contains(&(color.0 + step)) {
        color.0 += step;
    }
    color
}

/// A fill with its hover, pressed and line colours.
fn states((l, c, h): Lch, steps: [f64; 3]) -> [u32; 4] {
    let from = if l < DARKEST_STEP_BASE && steps[0] > 0. {
        DARKEST_STEP_BASE
    } else {
        l
    };
    [
        hex((l, c, h)),
        hex((from + steps[0], c, h)),
        hex((from + steps[1], c, h)),
        hex((from + steps[2], c, h)),
    ]
}

/// A strong colour: what is written in it on the layers in `grounds` can be read, and so can
/// what is written on it, hovered or not. Returns the ten tokens of its group.
fn strong(theme: &Theme, color: Lch, grounds: &[u32]) -> [u32; 10] {
    let dark = theme.ladder.dark;
    let (_, chroma, hue) = color;
    let white = 0xffffff;
    let ink = hex((0.17, (chroma * 0.4).min(0.045), hue));
    let reads = |c: Lch| grounds.iter().all(|g| contrast(hex(c), *g) >= CONTRAST);
    // White on a deep colour where it fits, as buttons are expected to look; else, in a dark
    // theme, ink on a light one.
    let white_on = fit(color, -0.005, |c| {
        contrast(white, hex(c)) >= CONTRAST && (dark || reads(c))
    });
    let (main, on) = if !dark || reads(white_on) {
        (white_on, white)
    } else {
        let main = fit(color, 0.005, |c| {
            reads(c) && contrast(ink, states(c, STRONG_STEPS)[2]) >= CONTRAST
        });
        (main, ink)
    };
    let [main, hover, active, line] = states(main, STRONG_STEPS);
    let (container, steps, on_container) = if dark {
        (
            (0.315, chroma.min(0.14) * 0.5, hue),
            DARK_STEPS,
            (0.915, 0.055, hue),
        )
    } else {
        (
            (0.895, chroma.min(0.14) * 0.34, hue),
            LIGHT_STEPS,
            (0.37, chroma.min(0.12), hue),
        )
    };
    let [c0, c1, c2, c3] = states(container, steps);
    let on_container = fit(on_container, if dark { 0.005 } else { -0.005 }, |c| {
        [c0, c1, c2]
            .iter()
            .all(|g| contrast(hex(c), *g) >= CONTRAST)
    });
    [
        main,
        hover,
        active,
        line,
        on,
        c0,
        c1,
        c2,
        c3,
        hex(on_container),
    ]
}

/// The layers of a theme: background, surface, surface variant and secondary container.
fn layers(theme: &Theme) -> [[u32; 4]; 4] {
    let Ladder {
        dark,
        window,
        surface,
        variant,
        secondary,
    } = theme.ladder;
    let (chroma, hue) = theme.tint;
    let steps = if dark { DARK_STEPS } else { LIGHT_STEPS };
    // White and black stay white and black (sRGB has no tint there); their steps have it.
    [window, surface, variant, secondary].map(|l| states((l, chroma, hue), steps))
}

/// The layers that coloured text is written on.
fn grounds(theme: &Theme) -> [u32; 3] {
    let [window, surface, variant, _] = layers(theme);
    [window[0], surface[0], variant[0]]
}

/// The 65 tokens of a theme, in the order of `ThemeDef::tokens`.
fn tokens(theme: &Theme) -> Vec<u32> {
    let dark = theme.ladder.dark;
    let [window, surface, variant, secondary] = layers(theme);
    let text = hex(theme.text);
    let mut tokens = Vec::with_capacity(65);
    for layer in [window, surface, variant] {
        tokens.extend(layer);
        tokens.push(text);
    }
    tokens.extend(strong(theme, theme.accent, &grounds(theme)));
    // Secondary: the text colour as a fill, and the quiet fill of secondary buttons.
    let (l, c, h) = theme.text;
    let toward_page = if dark { -1. } else { -1.8 };
    tokens.extend(states(
        (l, c, h),
        STRONG_STEPS.map(|step| -step * toward_page),
    ));
    tokens.push(surface[0]);
    tokens.extend(secondary);
    tokens.push(text);
    for (hue, in_dark, in_light) in STATUS {
        let (l, c, _) = if dark { in_dark } else { in_light };
        tokens.extend(strong(theme, (l, c, hue), &grounds(theme)));
    }
    tokens
}

/// Coloured text that is the same in every theme of one brightness: readable on the layers of
/// all of them.
fn shared(dark: bool, chroma: f64, hue: f64) -> u32 {
    let grounds: Vec<u32> = THEMES
        .iter()
        .filter(|theme| theme.ladder.dark == dark)
        .flat_map(grounds)
        .collect();
    let (l, step) = if dark { (0.80, 0.005) } else { (0.52, -0.005) };
    hex(fit((l, chroma, hue), step, |c| {
        grounds.iter().all(|g| contrast(hex(c), *g) >= CONTRAST)
    }))
}

/// The colours of the two standard themes on a phone: messages, lists, cells, inputs, text,
/// secondary text, accent, success and critical.
fn phone(dark: bool) -> [u32; 9] {
    let grey = |l: f64| hex((l, if l <= 0. || l >= 1. { 0. } else { 0.004 }, 275.));
    let [chat, sidebar, elevated, input, text, muted] = if dark {
        [0.0, 0.172, 0.214, 0.238, 0.962, 0.762].map(grey)
    } else {
        [1.0, 0.958, 0.958, 0.918, 0.0, 0.485].map(grey)
    };
    let strong = |hue: f64, chroma: f64| {
        let (l, step) = if dark { (0.66, 0.005) } else { (0.52, -0.005) };
        hex(fit((l, chroma, hue), step, |c| {
            // The accent carries white text on a phone.
            contrast(hex(c), sidebar) >= if dark { 3.5 } else { CONTRAST }
        }))
    };
    let (accent, green, red) = if dark {
        (
            hex((0.57, 0.20, 265.)),
            strong(152., 0.15),
            strong(24., 0.20),
        )
    } else {
        (
            hex((0.50, 0.19, 258.)),
            strong(156., 0.115),
            strong(23., 0.175),
        )
    };
    [
        chat, sidebar, elevated, input, text, muted, accent, green, red,
    ]
}

fn row(out: &mut String, values: &[u32]) {
    out.push_str("   ");
    for value in values {
        let _ = write!(out, " 0x{value:06x},");
    }
    out.push('\n');
}

fn list(out: &mut String, doc: &str, name: &str, groups: &[&[u32]]) {
    let count: usize = groups.iter().map(|group| group.len()).sum();
    let _ = write!(
        out,
        "\n{doc}#[rustfmt::skip]\npub const {name}: [u32; {count}] = [\n"
    );
    for group in groups {
        row(out, group);
    }
    out.push_str("];\n");
}

/// The text of `theme_colors.rs`.
pub fn generate() -> String {
    let mut out = String::from(
        "//! Made by `cargo xtask themes` from the choices in crates/xtask/src/themes.rs: change\n\
         //! them there and run it again.\n",
    );
    for theme in &THEMES {
        let t = tokens(theme);
        let groups = [
            &t[0..5],
            &t[5..10],
            &t[10..15],
            &t[15..25],
            &t[25..35],
            &t[35..45],
            &t[45..55],
            &t[55..65],
        ];
        list(&mut out, "", theme.name, &groups);
    }
    for (dark, kind) in [(false, "LIGHT"), (true, "DARK")] {
        let _ = write!(
            out,
            "\n/// Links in {} themes.\npub const LINK_{kind}: u32 = 0x{:06x};\n",
            kind.to_lowercase(),
            shared(dark, 0.14, LINK_HUE),
        );
        list(
            &mut out,
            "/// The colours of people's names.\n",
            &format!("USERS_{kind}"),
            &[&USER_HUES.map(|hue| shared(dark, 0.135, hue))],
        );
        list(
            &mut out,
            "/// A phone's messages, lists, cells, inputs, text, secondary text, accent, success\n\
             /// and critical.\n",
            &format!("PHONE_{kind}"),
            &[&phone(dark)],
        );
    }
    out
}

pub fn run(root: &Path, check: bool) -> Result<()> {
    let file = root.join(FILE);
    let text = generate();
    if check {
        let old = fs::read_to_string(&file).with_context(|| format!("cannot read {FILE}"))?;
        ensure!(
            old.replace("\r\n", "\n") == text,
            "{FILE} is out of date: run `cargo xtask themes`"
        );
    } else {
        fs::write(&file, text).with_context(|| format!("cannot write {FILE}"))?;
        println!("wrote {FILE}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_committed_colours_are_what_the_generator_makes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        run(&root, true).unwrap();
    }

    #[test]
    fn oklch_reaches_the_ends_and_stays_in_srgb() {
        assert_eq!(hex((0., 0., 0.)), 0x000000);
        assert_eq!(hex((1., 0., 0.)), 0xffffff);
        // sRGB red.
        assert_eq!(hex((0.627_955, 0.257_683, 29.234)), 0xff0000);
        // More chroma than there is: the hue stays, the channels do not wrap.
        let strong = hex((0.6, 0.5, 29.234));
        assert_eq!(strong >> 16, strong >> 16 & 0xff);
        assert!(strong >> 16 > (strong & 0xff));
    }

    #[test]
    fn every_theme_has_all_its_tokens() {
        for theme in &THEMES {
            assert_eq!(tokens(theme).len(), 65, "{}", theme.name);
        }
    }
}
