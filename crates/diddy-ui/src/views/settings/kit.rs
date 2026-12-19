//! Building blocks of the settings pages, drawn like the previous client's
//! `InsetSection`, `InsetGroup`, `InsetRow`, switches, selects and buttons
//! (`cinny/src/app/features/settings/inset-list`, measured from its running
//! web build): sections have a 16 px semibold title above a rounded card,
//! rows inside a card are separated by hairlines and carry a 13 px title, a
//! 12 px description and their control on the right.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, Entity, FontWeight, Hsla, MouseButton, Rems,
    SharedString, Window, deferred, div, px, rems, rgb,
};

use crate::components::{FieldFrame, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme};

/// A size given in px at the default text size, as rem so that it follows the
/// text size setting.
pub fn fs(px_at_100: f32) -> Rems {
    rems(px_at_100 / 16.)
}

/// How much of the text colour a settings card mixes into the surface.
const CARD_TINT: f32 = 0.03;

/// Opacity of a row's description (`RowDescription`).
const DESCRIPTION_OPACITY: f32 = 0.65;

/// Fill of a settings card: a hair above the surface in every theme, like the
/// previous client's `InsetGroup` (3 % of `Surface.OnContainer` mixed into
/// `Surface.Container`): `#f7f7f7` in Light, `#2c2c2c` in Dark, `#070707` on
/// the black DAAARK page.
pub fn card_fill(theme: &Theme) -> Hsla {
    blend(theme.background, theme.foreground, CARD_TINT)
}

/// Text colour of a row's description.
pub fn description_color(theme: &Theme) -> Hsla {
    theme.foreground.opacity(DESCRIPTION_OPACITY)
}

/// `over` laid on `base` at `alpha`, as one opaque colour (GPUI draws a box
/// shadow under a translucent fill, which CSS does not).
pub fn blend(base: Hsla, over: Hsla, alpha: f32) -> Hsla {
    let (b, o) = (gpui::Rgba::from(base), gpui::Rgba::from(over));
    gpui::Rgba {
        r: b.r + (o.r - b.r) * alpha,
        g: b.g + (o.g - b.g) * alpha,
        b: b.b + (o.b - b.b) * alpha,
        a: 1.,
    }
    .into()
}

/// Width of the centred content column of a page.
pub const COLUMN_WIDTH: f32 = 764.;

/// One `InsetSection`: a title and, below it, the given elements (usually
/// [`card`]s and [`hint`]s) 12 px apart.
pub fn section(title: impl Into<SharedString>, children: Vec<AnyElement>) -> AnyElement {
    v_flex()
        .gap(px(12.))
        .child(
            div()
                .px(px(2.))
                .text_size(fs(16.))
                .line_height(fs(22.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .children(children)
        .into_any_element()
}

/// A section whose title sits beside a control (e.g. the "Badge" legend).
pub fn section_with(
    title: impl Into<SharedString>,
    after: impl IntoElement,
    children: Vec<AnyElement>,
) -> AnyElement {
    v_flex()
        .gap(px(12.))
        .child(
            h_flex()
                .justify_between()
                .gap(px(8.))
                .px(px(2.))
                .child(
                    div()
                        .text_size(fs(16.))
                        .line_height(fs(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.into()),
                )
                .child(after),
        )
        .children(children)
        .into_any_element()
}

/// A rounded group of rows (`InsetGroup`). Rows are separated by hairlines.
pub fn card(cx: &App, rows: Vec<AnyElement>) -> AnyElement {
    let theme = cx.theme();
    let mut group = v_flex()
        .w_full()
        .rounded(px(12.))
        .border_1()
        .border_color(theme.border)
        .bg(card_fill(theme))
        .overflow_hidden();
    for (index, row) in rows.into_iter().enumerate() {
        // The hairline overlays the row's top edge instead of adding to its height.
        group = group.child(div().relative().w_full().child(row).when(index > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(theme.border),
            )
        }));
    }
    group.into_any_element()
}

/// Small grey text under a card (`InsetSection` footer).
pub fn hint(cx: &App, text: impl Into<SharedString>) -> AnyElement {
    div()
        .px(px(8.))
        .text_size(fs(12.))
        .line_height(fs(16.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

/// A title with an optional description on the left and a control on the
/// right (`InsetRow`).
pub fn row(
    cx: &App,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    after: Option<AnyElement>,
) -> AnyElement {
    row_between(cx, None, title, description, after)
}

/// A row with something before its title too (`InsetRow`'s `before`).
pub fn row_between(
    cx: &App,
    before: Option<AnyElement>,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    after: Option<AnyElement>,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .px(px(16.))
        .py(px(14.))
        .gap(px(20.))
        .children(before.map(|before| div().flex_none().child(before)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(fs(13.))
                        .line_height(fs(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title.into()),
                )
                .when_some(description, |el, description| {
                    el.child(
                        div()
                            .text_size(fs(12.))
                            .line_height(fs(16.))
                            .text_color(description_color(theme))
                            .child(description),
                    )
                }),
        )
        .children(after.map(|after| div().flex_none().child(after)))
        .min_h(px(60.))
        .into_any_element()
}

/// A row with extra content below the title (`InsetRow` with children).
pub fn row_with(
    cx: &App,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    after: Option<AnyElement>,
    below: AnyElement,
) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .px(px(16.))
        .py(px(14.))
        .gap(px(12.))
        .child(
            h_flex()
                .gap(px(20.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(fs(13.))
                                .line_height(fs(18.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(title.into()),
                        )
                        .when_some(description, |el, description| {
                            el.child(
                                div()
                                    .text_size(fs(12.))
                                    .line_height(fs(16.))
                                    .text_color(description_color(theme))
                                    .child(description),
                            )
                        }),
                )
                .children(after.map(|after| div().flex_none().child(after))),
        )
        .child(below)
        .into_any_element()
}

/// A row with a switch.
pub fn switch_row(
    cx: &App,
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    description: Option<&str>,
    on: bool,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    row(
        cx,
        title,
        description.map(|d| d.to_owned().into()),
        Some(switch(cx, id, on, on_change)),
    )
}

/// The previous client's switch: 44 × 24, outlined with a dark dot when off,
/// filled with a ticked knob when on.
pub fn switch(
    cx: &App,
    id: impl Into<ElementId>,
    on: bool,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let ring = theme.foreground;
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(44.))
        .h(px(24.))
        .rounded_full()
        .cursor_pointer()
        .when(on, |el| el.bg(theme.primary))
        .when(!on, |el| el.border(px(1.5)).border_color(ring))
        .child(if on {
            div()
                .absolute()
                .top(px(2.))
                .left(px(22.))
                .size(px(20.))
                .rounded_full()
                .bg(theme.primary_foreground)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Check, px(14.)).color(theme.primary))
        } else {
            div()
                .absolute()
                .top(px(4.))
                .left(px(4.))
                .size(px(14.))
                .rounded_full()
                .bg(ring)
        })
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_change(!on, window, cx)
        })
        .into_any_element()
}

/// How a [`button`] looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Grey, the default.
    Secondary,
    Primary,
    Critical,
    /// No fill, for quiet actions in a row.
    Quiet,
}

/// The small buttons of the previous client (folds `Button` size 300 with
/// `B300` text): 32 px high, 12 px padding, 6 px radius, 12 px medium text.
pub fn button(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    button_sized(cx, id, label, tone, false, true, on_click)
}

/// A 24 px pill, as the "Edit" and "Log Out" buttons of a device row.
pub fn pill(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    button_sized(cx, id, label, tone, true, true, on_click)
}

/// A 32 px pill with an icon before its label (the links under "About").
pub fn pill_icon(
    cx: &App,
    id: impl Into<ElementId>,
    glyph: Icon,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .h(px(32.))
        .px(px(16.))
        .gap(px(6.))
        .rounded_full()
        .bg(theme.secondary)
        .text_size(fs(12.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|el| el.bg(theme.secondary_hover))
        .child(icon(glyph, px(16.)).filled(true))
        .child(label.into())
        .on_click(move |event, window, cx| on_click(event, window, cx))
}

/// A disabled button, drawn at half strength.
pub fn disabled_button(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
) -> gpui::Stateful<gpui::Div> {
    button_sized(cx, id, label, tone, false, false, |_, _, _| {})
}

fn button_sized(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    small: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let (bg, hover, active, fg) = match tone {
        Tone::Secondary => (
            theme.secondary,
            theme.secondary_hover,
            theme.secondary_active,
            if theme.dark {
                theme.foreground
            } else {
                rgb(0x0d0d0d).into()
            },
        ),
        Tone::Primary => (
            theme.primary,
            theme.primary_hover,
            theme.primary_active,
            theme.primary_foreground,
        ),
        Tone::Critical => (
            theme.danger,
            theme.danger.opacity(0.9),
            theme.danger.opacity(0.8),
            theme.danger_foreground,
        ),
        Tone::Quiet => (
            gpui::transparent_black(),
            theme.ghost_hover,
            theme.ghost_active,
            theme.foreground,
        ),
    };
    h_flex()
        .id(id)
        .flex_none()
        .h(px(if small { 24. } else { 32. }))
        .px(px(12.))
        .gap(px(6.))
        .justify_center()
        .when(small, |el| el.rounded_full())
        .when(!small, |el| el.rounded(px(6.)))
        .text_size(fs(12.))
        .line_height(fs(16.))
        .font_weight(FontWeight::MEDIUM)
        .bg(bg)
        .text_color(fg)
        .when(!enabled, |el| el.opacity(0.45))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |el| el.bg(hover))
                .active(move |el| el.bg(active))
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_click(event, window, cx)
                })
        })
        .child(label.into())
}

/// The previous client's `SegmentedControl`: a grey track with the selected
/// option raised.
pub fn segmented(
    cx: &App,
    id: &'static str,
    options: &[&str],
    selected: usize,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let on_select = Rc::new(on_select);
    h_flex()
        .flex_none()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(theme.window)
        .border_1()
        .border_color(theme.surface_variant_line)
        .children(options.iter().enumerate().map(|(index, label)| {
            let on_select = on_select.clone();
            let is_selected = index == selected;
            div()
                .id((id, index))
                .h(px(26.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .text_size(fs(12.))
                .cursor_pointer()
                .when(is_selected, |el| {
                    el.bg(blend(theme.window, theme.foreground, 0.16))
                        .shadow(vec![gpui::BoxShadow {
                            color: gpui::black().opacity(0.2),
                            offset: gpui::point(px(0.), px(1.)),
                            blur_radius: px(2.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                })
                .when(!is_selected, |el| el.hover(|el| el.bg(theme.ghost_hover)))
                .child(SharedString::from(label.to_string()))
                .on_click(move |_, window, cx| on_select(index, window, cx))
        }))
        .into_any_element()
}

/// The previous client's select: an outlined soft button (1.5 px
/// `Secondary.ContainerLine` border, regular 13 px text) with a chevron that
/// opens a menu of the options below it.
pub fn select(
    cx: &mut App,
    window: &mut Window,
    id: impl Into<ElementId>,
    options: &[SharedString],
    selected: usize,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let open = window.use_keyed_state(id.clone(), cx, |_, _| false);
    let is_open = *open.read(cx);
    let theme = cx.theme().clone();
    let on_select = Rc::new(on_select);
    let label = options
        .get(selected)
        .cloned()
        .unwrap_or_else(|| "Select".into());
    let toggle = open.clone();
    let close = open.clone();
    div()
        .relative()
        .flex_none()
        .child(
            h_flex()
                .id(SharedString::from(format!("select-{id}")))
                .h(px(32.))
                .pl(px(12.))
                .pr(px(8.))
                .gap(px(4.))
                .rounded(px(6.))
                .border(px(1.5))
                .border_color(theme.secondary_line)
                .bg(theme.secondary)
                .text_color(if theme.dark {
                    theme.foreground
                } else {
                    rgb(0x0d0d0d).into()
                })
                .text_size(fs(13.))
                .line_height(fs(18.))
                .cursor_pointer()
                .hover(|el| el.bg(theme.secondary_hover))
                .child(label)
                .child(icon(Icon::ChevronBottom, px(16.)))
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |open, cx| {
                        *open = true;
                        cx.notify();
                    })
                }),
        )
        .when(is_open, |el| {
            el.child(deferred(
                v_flex()
                    .absolute()
                    .top(px(36.))
                    .right_0()
                    .min_w(px(160.))
                    .max_h(px(320.))
                    .p(px(4.))
                    .gap(px(2.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(move |_, _, cx| {
                        close.update(cx, |open, cx| {
                            *open = false;
                            cx.notify();
                        })
                    })
                    .children(options.iter().enumerate().map(|(index, option)| {
                        let on_select = on_select.clone();
                        let open = open.clone();
                        let current = index == selected;
                        h_flex()
                            .id(("option", index))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .gap(px(8.))
                            .text_size(fs(13.))
                            .cursor_pointer()
                            .when(current, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .child(div().flex_1().child(option.clone()))
                            .when(current, |el| el.child(icon(Icon::Check, px(14.))))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                open.update(cx, |open, cx| {
                                    *open = false;
                                    cx.notify();
                                });
                                on_select(index, window, cx)
                            })
                    })),
            ))
        })
        .into_any_element()
}

/// A text field in a settings row: a filled box with the input inside.
pub fn field(cx: &App, input: Entity<TextInput>) -> AnyElement {
    field_with(cx, input.clone(), input)
}

/// A field row around `content`, whose border follows the focus of `input`
/// (which `content` holds, next to its buttons).
pub fn field_with(cx: &App, input: Entity<TextInput>, content: impl IntoElement) -> AnyElement {
    let theme = cx.theme();
    let row = h_flex()
        .w_full()
        .h(px(40.))
        .px(px(12.))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(theme.secondary)
        .text_size(fs(13.))
        .child(content);
    FieldFrame::new(input, row).into_any_element()
}

/// An outline icon button of 32 px with a tinted square, as the expand
/// arrow of a device row.
pub fn icon_square(cx: &App, id: impl Into<ElementId>, glyph: Icon) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .flex_none()
        .size(px(32.))
        .justify_center()
        .rounded(px(6.))
        .bg(theme.secondary)
        .cursor_pointer()
        .hover(|el| el.bg(theme.secondary_hover))
        .child(icon(glyph, px(16.)))
}

/// The 52 px header of a settings sheet: "sheet / page", the page's own
/// actions and the round close button.
pub fn sheet_header(
    cx: &App,
    sheet: &'static str,
    page: &'static str,
    actions: Vec<AnyElement>,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_none()
        .h(px(52.))
        .pl(px(20.))
        .pr(px(12.))
        .gap(px(8.))
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .text_size(fs(13.))
                .line_height(fs(18.))
                .child(div().text_color(theme.muted_foreground).child(sheet))
                .child(div().text_color(theme.muted_foreground).child("/"))
                .child(div().font_weight(FontWeight::MEDIUM).child(page)),
        )
        .children(actions)
        .child(
            div()
                .id("sheet-close")
                .flex_none()
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.surface_variant)
                .cursor_pointer()
                .hover(|el| el.bg(theme.secondary))
                .child(icon(Icon::Cross, px(20.)))
                .on_click(on_close),
        )
        .into_any_element()
}

/// An error line in the critical colour.
pub fn error_line(cx: &App, text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(fs(12.))
        .text_color(cx.theme().danger)
        .child(text.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::def;

    fn hex(color: Hsla) -> u32 {
        let c = gpui::Rgba::from(color);
        let byte = |v: f32| (v * 255.).round() as u32;
        (byte(c.r) << 16) | (byte(c.g) << 8) | byte(c.b)
    }

    #[test]
    fn card_fill_matches_the_previous_clients_light_and_dark_cards() {
        assert_eq!(hex(card_fill(&Theme::light(None))), 0xf7f7f7);
        assert_eq!(hex(card_fill(&Theme::dark(None))), 0x2c2c2c);
    }

    #[test]
    fn card_fill_follows_the_theme_surface() {
        // DAAARK: a near-black card on the black page, not a grey slab.
        let daaark = Theme::from_def(def("daaark"), None);
        assert_eq!(hex(card_fill(&daaark)), 0x070707);
        // Silver: a hair darker than its #eaeaea surface.
        let silver = Theme::from_def(def("silver"), None);
        assert_eq!(hex(card_fill(&silver)), 0xe3e3e3);
    }

    #[test]
    fn card_fill_is_opaque_and_stays_close_to_the_surface() {
        for theme in crate::theme_data::THEMES.iter() {
            let theme = Theme::from_def(theme, None);
            let fill = card_fill(&theme);
            assert_eq!(gpui::Rgba::from(fill).a, 1.);
            let (surface, fill) = (gpui::Rgba::from(theme.background), gpui::Rgba::from(fill));
            assert!((surface.r - fill.r).abs() <= 0.03 + 1e-4);
        }
    }

    #[test]
    fn descriptions_are_the_text_colour_at_65_percent() {
        let theme = Theme::dark(None);
        let description = description_color(&theme);
        assert_eq!(description.a, theme.foreground.a * 0.65);
        assert_eq!(description.l, theme.foreground.l);
    }
}
