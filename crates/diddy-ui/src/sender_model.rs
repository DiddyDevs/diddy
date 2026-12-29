use diddy_core::UserProfile;
use gpui::Hsla;

use crate::profile_model::{name_color, parse_color};
use crate::theme::Theme;

const WHITE: (f32, f32, f32) = (0.950_47, 1.0, 1.088_83);

pub(crate) fn to_linear(v: f32) -> f32 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(v: f32) -> f32 {
    let v = v.clamp(0., 1.);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}

fn lab_f(t: f32) -> f32 {
    const D: f32 = 6. / 29.;
    if t > D * D * D {
        t.cbrt()
    } else {
        t / (3. * D * D) + 4. / 29.
    }
}

fn lab_f_inverse(t: f32) -> f32 {
    const D: f32 = 6. / 29.;
    if t > D {
        t * t * t
    } else {
        3. * D * D * (t - 4. / 29.)
    }
}

/// sRGB (0 to 1) to CIE L*a*b* (D65).
fn rgb_to_lab((r, g, b): (f32, f32, f32)) -> (f32, f32, f32) {
    let (r, g, b) = (to_linear(r), to_linear(g), to_linear(b));
    let x = 0.4124 * r + 0.3576 * g + 0.1805 * b;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let z = 0.0193 * r + 0.1192 * g + 0.9505 * b;
    let (fx, fy, fz) = (lab_f(x / WHITE.0), lab_f(y / WHITE.1), lab_f(z / WHITE.2));
    (116. * fy - 16., 500. * (fx - fy), 200. * (fy - fz))
}

fn lab_to_rgb((l, a, b): (f32, f32, f32)) -> (f32, f32, f32) {
    let fy = (l + 16.) / 116.;
    let (fx, fz) = (fy + a / 500., fy - b / 200.);
    let x = lab_f_inverse(fx) * WHITE.0;
    let y = lab_f_inverse(fy) * WHITE.1;
    let z = lab_f_inverse(fz) * WHITE.2;
    let r = 3.2406 * x - 1.5372 * y - 0.4986 * z;
    let g = -0.9689 * x + 1.8758 * y + 0.0415 * z;
    let b = 0.0557 * x - 0.2040 * y + 1.0570 * z;
    (from_linear(r), from_linear(g), from_linear(b))
}

/// The least L* a name may have on a dark background, and the most on a light
/// one.
const MIN_ON_DARK: f32 = 62.;
const MAX_ON_LIGHT: f32 = 48.;

/// `color` made readable on the theme's background, with the same hue.
pub fn accessible_color(color: Hsla, dark: bool) -> Hsla {
    let rgba = gpui::Rgba::from(color);
    let (lightness, a, b) = rgb_to_lab((rgba.r, rgba.g, rgba.b));
    let target = if dark {
        lightness.max(MIN_ON_DARK)
    } else {
        lightness.min(MAX_ON_LIGHT)
    };
    if target == lightness {
        return color;
    }
    // Not every hue is as colourful at every lightness: fade it towards grey
    // until the screen can show it, rather than let clipping turn the hue.
    let (r, g, blue) = (0..=20)
        .rev()
        .map(|step| step as f32 / 20.)
        .find_map(|chroma| {
            let wanted = (target, a * chroma, b * chroma);
            let rgb = lab_to_rgb(wanted);
            let got = rgb_to_lab(rgb);
            let close = |x: f32, y: f32| (x - y).abs() < 1.;
            (close(got.0, wanted.0) && close(got.1, wanted.1) && close(got.2, wanted.2))
                .then_some(rgb)
        })
        .unwrap_or_else(|| lab_to_rgb((target, 0., 0.)));
    gpui::Rgba {
        r,
        g,
        b: blue,
        a: rgba.a,
    }
    .into()
}

pub fn sender_color(
    user_id: &str,
    profile: Option<&UserProfile>,
    tag_color: Option<&str>,
    legacy: bool,
    theme: &Theme,
) -> Option<Hsla> {
    if profile.and_then(UserProfile::name_color).is_some() {
        return Some(name_color(user_id, profile, theme));
    }
    if legacy {
        return Some(theme.user_color(user_id));
    }
    tag_color
        .and_then(parse_color)
        .map(|color| accessible_color(color, theme.dark))
}

pub fn hashed_names(legacy_setting: bool, direct: bool) -> bool {
    legacy_setting || direct
}

/// What a power tag's icon is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagIcon {
    Emoji(String),
    /// An `mxc://` image.
    Image(String),
}

pub fn tag_icon(key: &str) -> TagIcon {
    if key.starts_with("mxc://") {
        TagIcon::Image(key.to_owned())
    } else {
        TagIcon::Emoji(key.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::rgb;

    fn lightness(color: Hsla) -> f32 {
        let rgb = gpui::Rgba::from(color);
        rgb_to_lab((rgb.r, rgb.g, rgb.b)).0
    }

    #[test]
    fn lab_round_trips() {
        for value in [0x336699, 0xff8800, 0x777777, 0x000000, 0xffffff] {
            let color = gpui::Rgba::from(Hsla::from(rgb(value)));
            let back = lab_to_rgb(rgb_to_lab((color.r, color.g, color.b)));
            assert!((back.0 - color.r).abs() < 0.01, "{value:x}");
            assert!((back.1 - color.g).abs() < 0.01, "{value:x}");
            assert!((back.2 - color.b).abs() < 0.01, "{value:x}");
        }
    }

    /// The angle of the colour in the a*b* plane.
    fn hue(color: Hsla) -> f32 {
        let rgb = gpui::Rgba::from(color);
        let (_, a, b) = rgb_to_lab((rgb.r, rgb.g, rgb.b));
        b.atan2(a)
    }

    #[test]
    fn colours_are_made_readable_and_keep_their_hue() {
        for value in [
            0x000000, 0xffffff, 0x0000ff, 0xffff00, 0xff0000, 0x00ff00, 0x101040, 0xffe0e0,
        ] {
            let color = Hsla::from(rgb(value));
            let on_dark = accessible_color(color, true);
            let on_light = accessible_color(color, false);
            assert!(lightness(on_dark) >= MIN_ON_DARK - 1., "{value:x}");
            assert!(lightness(on_light) <= MAX_ON_LIGHT + 1., "{value:x}");
            let grey = matches!(value, 0x000000 | 0xffffff);
            for made in [on_dark, on_light] {
                assert!(grey || (hue(made) - hue(color)).abs() < 0.1, "{value:x}");
            }
        }
    }

    #[test]
    fn readable_colours_stay_as_they_are() {
        let light = Hsla::from(rgb(0xb0c8ff));
        assert_eq!(accessible_color(light, true), light);
        let deep = Hsla::from(rgb(0x204080));
        assert_eq!(accessible_color(deep, false), deep);
    }

    #[test]
    fn names_take_the_tag_colour_and_the_hash_only_in_legacy_mode() {
        let theme = Theme::dark(None);
        let id = "@ava:example.org";
        // The tag colour, made readable on the dark theme.
        let tagged = sender_color(id, None, Some("#0088ff"), false, &theme).unwrap();
        assert!(lightness(tagged) >= 59.);
        // The legacy setting swaps it for the hashed colour.
        assert_eq!(
            sender_color(id, None, Some("#0088ff"), true, &theme),
            Some(theme.user_color(id))
        );
        // No tag colour: the text colour, not a hashed one.
        assert_eq!(sender_color(id, None, None, false, &theme), None);
        // A colour that is not hex is no colour.
        assert_eq!(sender_color(id, None, Some("red"), false, &theme), None);
    }

    #[test]
    fn direct_chats_colour_names_by_user_id() {
        assert!(!hashed_names(false, false));
        assert!(hashed_names(true, false));
        assert!(hashed_names(false, true));
        let theme = Theme::light(None);
        let id = "@leo:example.org";
        assert_eq!(
            sender_color(id, None, Some("#0088ff"), hashed_names(false, true), &theme),
            Some(theme.user_color(id))
        );
    }

    #[test]
    fn tag_icons_are_emoji_or_images() {
        assert_eq!(tag_icon("👑"), TagIcon::Emoji("👑".into()));
        assert_eq!(
            tag_icon("mxc://x.org/abc"),
            TagIcon::Image("mxc://x.org/abc".into())
        );
    }
}
