//! How a name is drawn in its owner's name style (`nameStyle`): font, bold,
//! italic, a solid colour or a gradient, and an effect. Mirrors the previous
//! client's `buildNameStyleCss`; GPUI has no gradient text, so a gradient is
//! drawn as one colour per character along it.

use diddy_core::profile::NameStyle;
use gpui::{Hsla, Rgba};

use crate::profile_model::{parse_color, readable};
use crate::theme::Theme;

/// The previous client's fonts are system fonts ("no downloads needed"); the
/// stacks add the usual Linux and Windows equivalents. GPUI falls back to
/// the UI font when none of them is installed.
pub fn font_stack(font: &str) -> &'static [&'static str] {
    match font {
        "serif" => &[
            "Georgia",
            "Times New Roman",
            "DejaVu Serif",
            "Liberation Serif",
            "Noto Serif",
        ],
        "mono" => &[
            "Menlo",
            "Consolas",
            "Courier New",
            "DejaVu Sans Mono",
            crate::assets::MONO_FONT,
        ],
        "rounded" => &[
            "Arial Rounded MT Bold",
            "Trebuchet MS",
            "Nunito",
            "Comfortaa",
            "Ubuntu",
        ],
        "impact" => &["Impact", "Arial Black", "Anton", "DejaVu Sans Condensed"],
        "script" => &[
            "Snell Roundhand",
            "Brush Script MT",
            "Segoe Script",
            "URW Chancery L",
            "Z003",
        ],
        "fantasy" => &["Papyrus", "Chiller", "Jokerman", "Purisa"],
        "marker" => &["Marker Felt", "Comic Sans MS", "Comic Neue", "Purisa"],
        _ => &[],
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NameEffect {
    #[default]
    None,
    Glow,
    Shadow,
    Outline,
}

/// The colours of the name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NameFill {
    /// The colour the place gives names (power tag, hashed ID or the text).
    Default,
    Solid(Hsla),
    /// From `from` to `to`; `across` is how much of the gradient runs along
    /// the line (1 for a left-to-right one, 0 for top-to-bottom).
    Gradient {
        from: Hsla,
        to: Hsla,
        across: f32,
    },
}

/// A name style ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedNameStyle {
    /// Font families to try, first wins; empty for the UI font.
    pub fonts: &'static [&'static str],
    pub bold: bool,
    pub italic: bool,
    pub fill: NameFill,
    pub effect: NameEffect,
    /// The colour of the glow or outline: the solid colour or the gradient's
    /// start.
    pub effect_color: Option<Hsla>,
}

impl ResolvedNameStyle {
    pub fn is_plain(&self) -> bool {
        self.fonts.is_empty()
            && !self.bold
            && !self.italic
            && self.fill == NameFill::Default
            && self.effect == NameEffect::None
    }
}

/// `buildNameStyleCss`: everything is checked, as other users write it.
/// Colours are made readable on the theme like single name colours.
pub fn resolve_name_style(style: Option<&NameStyle>, theme: &Theme) -> ResolvedNameStyle {
    let Some(style) = style else {
        return ResolvedNameStyle {
            fonts: &[],
            bold: false,
            italic: false,
            fill: NameFill::Default,
            effect: NameEffect::None,
            effect_color: None,
        };
    };
    let color = |value: &str| parse_color(value).map(|c| readable(c, theme));
    let gradient = style.gradient.as_ref().and_then(|g| {
        let from = color(&g.from)?;
        let to = color(&g.to)?;
        let angle = g.angle.filter(|a| a.is_finite()).unwrap_or(90.);
        Some((from, to, angle))
    });
    let fill = match gradient {
        Some((from, to, angle)) => NameFill::Gradient {
            from,
            to,
            across: (angle.to_radians().sin() as f32).clamp(-1., 1.),
        },
        None => style
            .color
            .as_deref()
            .and_then(color)
            .map_or(NameFill::Default, NameFill::Solid),
    };
    let effect_color = match fill {
        NameFill::Solid(color) => Some(color),
        NameFill::Gradient { from, .. } => Some(from),
        NameFill::Default => None,
    };
    let effect = match style.effect.as_deref() {
        Some("glow") if effect_color.is_some() => NameEffect::Glow,
        Some("shadow") => NameEffect::Shadow,
        Some("outline") if effect_color.is_some() => NameEffect::Outline,
        _ => NameEffect::None,
    };
    ResolvedNameStyle {
        fonts: style.font.as_deref().map_or(&[], font_stack),
        bold: style.bold == Some(true),
        italic: style.italic == Some(true),
        fill,
        effect,
        effect_color,
    }
}

fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let (a, b) = (Rgba::from(from), Rgba::from(to));
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    }
    .into()
}

/// One colour per character of a `count` characters long name along a
/// gradient. A gradient that does not run along the line (`across` 0) gives
/// every character the colour of its middle.
pub fn gradient_colors(from: Hsla, to: Hsla, across: f32, count: usize) -> Vec<Hsla> {
    (0..count)
        .map(|ix| {
            let position = if count <= 1 {
                0.5
            } else {
                ix as f32 / (count - 1) as f32
            };
            let t = (0.5 + (position - 0.5) * across).clamp(0., 1.);
            mix(from, to, t)
        })
        .collect()
}

/// Offsets (in px) of the copies drawn behind the name for an effect, and
/// how opaque they are.
pub fn effect_layers(effect: NameEffect) -> (&'static [(f32, f32)], f32) {
    const AROUND: [(f32, f32); 8] = [
        (-1., -1.),
        (0., -1.),
        (1., -1.),
        (-1., 0.),
        (1., 0.),
        (-1., 1.),
        (0., 1.),
        (1., 1.),
    ];
    const CROSS: [(f32, f32); 4] = [(-0.5, 0.), (0.5, 0.), (0., -0.5), (0., 0.5)];
    match effect {
        NameEffect::None => (&[], 0.),
        NameEffect::Glow => (&AROUND, 0.35),
        NameEffect::Shadow => (&[(0., 2.)], 0.6),
        NameEffect::Outline => (&CROSS, 1.),
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::profile::Gradient;

    use super::*;
    use crate::theme::Theme;

    fn style(json: serde_json::Value) -> NameStyle {
        let profile = diddy_core::DiddyProfile::from_json(&serde_json::json!({
            "v": 1, "nameStyle": json
        }))
        .unwrap();
        profile.name_style.unwrap()
    }

    #[test]
    fn no_style_is_plain() {
        let theme = Theme::dark(None);
        assert!(resolve_name_style(None, &theme).is_plain());
        assert!(resolve_name_style(Some(&NameStyle::default()), &theme).is_plain());
    }

    #[test]
    fn fonts_and_weights() {
        let theme = Theme::light(None);
        let resolved = resolve_name_style(
            Some(&style(
                serde_json::json!({"font": "serif", "bold": true, "italic": true}),
            )),
            &theme,
        );
        assert_eq!(resolved.fonts.first(), Some(&"Georgia"));
        assert!(resolved.bold && resolved.italic);
        assert!(font_stack("default").is_empty());
        assert!(font_stack("comic").is_empty());
        for font in [
            "serif", "mono", "rounded", "impact", "script", "fantasy", "marker",
        ] {
            assert!(!font_stack(font).is_empty(), "{font}");
        }
    }

    #[test]
    fn gradients_win_over_colours() {
        let theme = Theme::dark(None);
        let style = NameStyle {
            color: Some("#ff0000".into()),
            gradient: Some(Gradient {
                from: "#ff0000".into(),
                to: "#0000ff".into(),
                angle: None,
            }),
            effect: Some("glow".into()),
            ..Default::default()
        };
        let resolved = resolve_name_style(Some(&style), &theme);
        let NameFill::Gradient { across, from, .. } = resolved.fill else {
            panic!("{:?}", resolved.fill);
        };
        assert!((across - 1.).abs() < 1e-6, "90° runs along the line");
        assert_eq!(resolved.effect, NameEffect::Glow);
        assert_eq!(resolved.effect_color, Some(from));
    }

    #[test]
    fn effects_need_a_colour_except_shadow() {
        let theme = Theme::dark(None);
        let glow = resolve_name_style(Some(&style(serde_json::json!({"effect": "glow"}))), &theme);
        assert_eq!(glow.effect, NameEffect::None);
        let shadow = resolve_name_style(
            Some(&style(serde_json::json!({"effect": "shadow"}))),
            &theme,
        );
        assert_eq!(shadow.effect, NameEffect::Shadow);
        assert_eq!(effect_layers(NameEffect::Shadow).0, [(0., 2.)]);
        assert!(effect_layers(NameEffect::None).0.is_empty());
    }

    #[test]
    fn gradient_runs_over_the_characters() {
        let red: Hsla = gpui::rgb(0xff0000).into();
        let blue: Hsla = gpui::rgb(0x0000ff).into();
        let colors = gradient_colors(red, blue, 1., 3);
        assert_eq!(colors.len(), 3);
        assert_eq!(Rgba::from(colors[0]).r, 1.);
        assert!((Rgba::from(colors[1]).r - 0.5).abs() < 0.01);
        assert!((Rgba::from(colors[2]).b - 1.).abs() < 0.01);
        // Top to bottom: every character gets the middle.
        let flat = gradient_colors(red, blue, 0., 4);
        assert!(flat.iter().all(|c| (Rgba::from(*c).r - 0.5).abs() < 0.01));
        assert_eq!(gradient_colors(red, blue, 1., 1).len(), 1);
    }
}
