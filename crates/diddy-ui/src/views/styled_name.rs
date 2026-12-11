//! A display name in its owner's name style: font, bold, italic, colour or
//! gradient and effect. Used wherever a name stands for a person: the
//! timeline sender, reply quotes, member rows and the profile card. The rules
//! are in `name_style_model.rs`.

use diddy_core::UserProfile;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, FontFallbacks, FontWeight, HighlightStyle, Hsla, SharedString, StyledText,
    div, px,
};

use crate::name_style_model::{
    NameFill, ResolvedNameStyle, effect_layers, gradient_colors, resolve_name_style,
};
use crate::theme::ActiveTheme as _;

/// The style of `profile`'s name, resolved for the current theme.
pub fn name_style_of(profile: Option<&UserProfile>, cx: &App) -> ResolvedNameStyle {
    let style = profile
        .and_then(|p| p.diddy.as_ref())
        .and_then(|d| d.name_style.as_ref());
    resolve_name_style(style, cx.theme())
}

fn with_font(mut el: gpui::Div, style: &ResolvedNameStyle) -> gpui::Div {
    if let Some((family, fallbacks)) = style.fonts.split_first() {
        let text_style = el.text_style();
        text_style.font_family = Some(SharedString::new_static(family));
        text_style.font_fallbacks = Some(FontFallbacks::from_fonts(
            fallbacks.iter().map(|f| (*f).to_owned()).collect(),
        ));
    }
    el.when(style.bold, |el| el.font_weight(FontWeight::BOLD))
        .when(style.italic, |el| el.italic())
}

/// The text of the name, coloured per character for a gradient.
fn name_text(name: &SharedString, fill: NameFill) -> StyledText {
    let text = StyledText::new(name.clone());
    let NameFill::Gradient { from, to, across } = fill else {
        return text;
    };
    let colors = gradient_colors(from, to, across, name.chars().count());
    let highlights = name
        .char_indices()
        .zip(colors)
        .map(|((start, ch), color)| {
            (
                start..start + ch.len_utf8(),
                HighlightStyle {
                    color: Some(color),
                    ..Default::default()
                },
            )
        })
        .collect::<Vec<_>>();
    text.with_highlights(highlights)
}

/// `name` drawn in `style`. A plain style draws in the colour of the place
/// (`base`, or the inherited text colour without one). The element does not
/// truncate by itself; the place around it does.
pub fn styled_name(
    name: impl Into<SharedString>,
    style: &ResolvedNameStyle,
    base: Option<Hsla>,
) -> AnyElement {
    let name = name.into();
    let color = match style.fill {
        NameFill::Solid(color) => Some(color),
        _ => base,
    };
    let text = with_font(div().min_w_0().truncate(), style)
        .when_some(color, |el, color| el.text_color(color))
        .child(name_text(&name, style.fill));
    let (offsets, opacity) = effect_layers(style.effect);
    if offsets.is_empty() {
        return text.into_any_element();
    }
    let shade = match style.effect {
        crate::name_style_model::NameEffect::Shadow => gpui::black(),
        _ => style.effect_color.unwrap_or(gpui::black()),
    }
    .opacity(opacity);
    let copies = offsets.iter().map(|(x, y)| {
        with_font(
            div()
                .absolute()
                .top(px(*y))
                .left(px(*x))
                .w_full()
                .truncate(),
            style,
        )
        .text_color(shade)
        .child(name.clone())
    });
    div()
        .relative()
        .min_w_0()
        .children(copies)
        .child(text)
        .into_any_element()
}
