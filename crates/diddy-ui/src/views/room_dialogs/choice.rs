//! The parts the dialogs are made of: a labelled field, a row with a switch,
//! and a group of choices. A group of cards is one stop for
//! Tab; the arrows move inside it.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, Div, ElementId, FontWeight, IntoElement, KeyDownEvent, SharedString, Window, div, px,
};

use crate::components::{Toggle, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// One card of a group.
pub(super) struct Choice {
    pub glyph: Icon,
    pub title: &'static str,
    pub text: &'static str,
}

/// The card an arrow key leads to from `current`, going around at the ends.
fn arrow_step(key: &str, current: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "left" | "up" => Some((current + count - 1) % count),
        "right" | "down" => Some((current + 1) % count),
        _ => None,
    }
}

pub(super) fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(fs(font_size::CAPTION))
        .line_height(fs(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// As [`label`] over a part of a phone's form: the quiet title of a section.
pub(super) fn section_label(text: impl Into<SharedString>, theme: &Theme) -> Div {
    if theme.cell.is_none() {
        return label(text);
    }
    div()
        .px(px(4.))
        .text_size(fs(13.))
        .line_height(fs(18.))
        .text_color(theme.muted_foreground)
        .child(text.into())
}

/// A part of the form under its label.
pub(super) fn field(
    title: impl Into<SharedString>,
    content: impl IntoElement,
    theme: &Theme,
) -> Div {
    v_flex()
        .flex_none()
        .gap(px(6.))
        .child(section_label(title, theme))
        .child(content)
}

/// A title, an explanation and a switch, in one row.
pub(in crate::views) fn switch_row(
    id: &'static str,
    title: impl Into<SharedString>,
    text: &'static str,
    on: bool,
    change: impl Fn(bool, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> Div {
    let title: SharedString = title.into();
    let toggle = Toggle::new(id, title.clone(), on)
        .description(text)
        .on_change(change);
    h_flex()
        .flex_none()
        .gap(px(12.))
        .px(px(12.))
        .py(px(8.))
        .rounded(radius::ROW)
        .bg(theme.surface_variant)
        .when_some(theme.cell, |el, cell| {
            el.bg(cell).rounded(px(18.)).px(px(16.)).py(px(12.))
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .line_height(fs(16.))
                        .text_color(theme.muted_foreground)
                        .child(text),
                ),
        )
        .child(toggle)
}

/// Cards of which one is chosen, side by side. `pick` gets the index of the
/// card that was clicked or reached with an arrow key.
pub(super) fn radio_cards(
    id: &'static str,
    choices: Vec<Choice>,
    selected: usize,
    pick: impl Fn(usize, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let count = choices.len();
    let state = window.use_keyed_state(ElementId::Name(id.into()), cx, |_, _| Vec::new());
    let handles = state.update(cx, |handles, cx| {
        handles.resize_with(count, || cx.focus_handle());
        handles.clone()
    });
    let theme = cx.theme().clone();
    let phone = crate::state::on_phone(cx);
    let pick = Rc::new(pick);
    let cards = choices.into_iter().enumerate().map(|(ix, choice)| {
        let chosen = ix == selected;
        let ring = focus::ring(&theme);
        let (click, arrows) = (pick.clone(), pick.clone());
        let neighbours = handles.clone();
        let fill = if chosen {
            theme.primary.opacity(0.08)
        } else {
            theme.surface_variant
        };
        let hover = if chosen {
            theme.primary.opacity(0.12)
        } else {
            theme.surface_variant_active
        };
        v_flex()
            .id((id, ix))
            .track_focus(&handles[ix].clone().tab_index(0).tab_stop(chosen))
            .focus_visible(move |el| el.shadow(ring))
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .px(px(12.))
            .py(px(10.))
            .rounded(radius::ROW)
            .border_1()
            .border_color(if chosen {
                theme.primary
            } else {
                theme.surface_variant_line
            })
            .bg(fill)
            .when(phone, |el| {
                el.flex_none()
                    .w_full()
                    .rounded(px(0.))
                    .when(ix == 0, |el| el.rounded_t(px(14.)))
                    .when(ix + 1 == count, |el| el.rounded_b(px(14.)))
                    .border_0()
                    .px(px(16.))
                    .py(px(9.))
                    .gap(px(2.))
                    .bg(theme.cell.unwrap_or(theme.surface_variant))
                    .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
            })
            .hover(move |el| el.bg(hover))
            .cursor_pointer()
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(icon(choice.glyph, px(16.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(!phone, |el| el.truncate())
                            .when(phone, |el| el.text_size(fs(14.)).line_height(fs(19.)))
                            .font_weight(if phone {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::SEMIBOLD
                            })
                            .child(choice.title),
                    )
                    // Keeps its room when empty, so picking moves nothing.
                    .child(div().flex_none().size(px(16.)).when(chosen, |el| {
                        el.child(icon(Icon::Check, px(16.)).color(theme.primary))
                    })),
            )
            .child(
                div()
                    .text_size(fs(font_size::CAPTION))
                    .line_height(fs(16.))
                    .text_color(theme.muted_foreground)
                    .when(phone, |el| {
                        el.pl(px(22.)).text_size(fs(12.)).line_height(fs(16.))
                    })
                    .child(choice.text),
            )
            .on_click(move |_, window, cx| click(ix, window, cx))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let Some(next) = arrow_step(&event.keystroke.key, ix, count) else {
                    return;
                };
                cx.stop_propagation();
                arrows(next, window, cx);
                window.focus(&neighbours[next], cx);
            })
    });
    h_flex()
        .flex_none()
        .items_stretch()
        .gap(px(8.))
        .when(phone, |el| {
            el.flex_col().gap_0().rounded(px(18.)).overflow_hidden()
        })
        .children(cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_go_around_the_group() {
        assert_eq!(arrow_step("right", 0, 3), Some(1));
        assert_eq!(arrow_step("down", 2, 3), Some(0));
        assert_eq!(arrow_step("left", 0, 3), Some(2));
        assert_eq!(arrow_step("up", 2, 3), Some(1));
        assert_eq!(arrow_step("tab", 0, 3), None);
        assert_eq!(arrow_step("left", 0, 0), None);
    }
}
