use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, Div, ElementId, Hsla, IntoElement, Pixels, Point, RenderOnce,
    SharedString, Stateful, Window, anchored, deferred, div, px,
};

use super::layout;
use crate::components::motion::{self, From};
use crate::components::sheet::PopoverSheet;
use crate::components::{Tooltip, close_on_escape, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::on_phone;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// The colours of a soft button.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The quiet grey of a button that has nothing to report.
    Neutral,
    /// Muted or off.
    Critical,
    /// Camera or sharing on, or its menu open.
    Primary,
}

/// Background and text colour of a soft button of `tone`.
pub fn soft(theme: &Theme, tone: Tone) -> (Hsla, Hsla) {
    match tone {
        Tone::Neutral => (theme.surface_variant, theme.foreground),
        Tone::Critical => (theme.critical_container, theme.critical_on_container),
        Tone::Primary => (theme.primary_container, theme.primary_on_container),
    }
}

/// The fill a button takes under the pointer: a little of the text colour on top.
pub fn hovered(bg: Hsla, fg: Hsla) -> Hsla {
    bg.blend(fg.opacity(if fg.l > 0.5 { 0.08 } else { 0.06 }))
}

/// The rounded bar the call controls sit on.
pub fn control_card(theme: &Theme) -> Div {
    h_flex()
        .flex_none()
        .justify_center()
        .gap(px(layout::BAR_GAP))
        .p(px(layout::BAR_PADDING - 1.))
        .rounded(radius::SHEET)
        .border_1()
        .border_color(theme.rim)
        .bg(theme.menu)
        .shadow(theme.shadow_2())
        .text_color(theme.foreground)
}

/// A hairline between two groups of the bar.
pub fn divider(theme: &Theme) -> Div {
    div().flex_none().w(px(1.)).h(px(24.)).bg(theme.border)
}

/// One soft icon button of the bar.
pub fn control_button(
    id: impl Into<ElementId>,
    glyph: Icon,
    filled: bool,
    tone: Tone,
    tip: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let phone = on_phone(cx);
    let (bg, fg) = if phone {
        round_colours(theme, filled)
    } else {
        soft(theme, tone)
    };
    let tip: SharedString = tip.into();
    let button = div()
        .id(id)
        .relative()
        .size(px(if phone {
            layout::PHONE_BUTTON
        } else {
            layout::BUTTON
        }))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .map(|el| {
            if phone {
                el.rounded_full()
            } else {
                el.rounded(radius::ROW)
            }
        })
        .bg(bg)
        .text_color(fg);
    focus::control(button, theme)
        .cursor_pointer()
        .hover(move |el| el.bg(hovered(bg, fg)))
        .active(move |el| el.bg(hovered(bg, fg).blend(fg.opacity(0.05))))
        .when(!phone, |el| {
            el.tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        })
        .child(icon(glyph, px(if phone { 26. } else { 24. })).filled(filled || phone))
}

/// The round buttons of a call on a phone: inverted while what they stand for is on, as in the
/// system's own calls.
pub fn round_colours(theme: &Theme, on: bool) -> (Hsla, Hsla) {
    if on {
        (theme.foreground, theme.background)
    } else {
        (theme.secondary, theme.foreground)
    }
}

/// Phones show only the button. The in-call speaker picker is in More.
pub fn split(
    id: impl Into<ElementId>,
    main: Stateful<Div>,
    chevron: Stateful<Div>,
    cx: &App,
) -> Stateful<Div> {
    if on_phone(cx) {
        return div().id(id).flex_none().child(main);
    }
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_stretch()
        .child(main.rounded_r_none())
        .child(chevron)
}

/// The chevron of a split button in its `tone`, with a hairline on its left.
pub fn chevron(
    id: impl Into<ElementId>,
    tip: impl Into<SharedString>,
    tone: Tone,
    open: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (bg, fg) = soft(theme, tone);
    let tip: SharedString = tip.into();
    let chevron = div()
        .id(id)
        .relative()
        .w(px(layout::CHEVRON))
        .h(px(layout::BUTTON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_r(radius::ROW)
        .border_l_1()
        .border_color(fg.opacity(0.12))
        .bg(if open { bg.blend(fg.opacity(0.1)) } else { bg })
        .text_color(fg);
    focus::control(chevron, theme)
        .cursor_pointer()
        .hover(move |el| el.bg(bg.blend(fg.opacity(0.1))))
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .child(icon(
            if open {
                Icon::ChevronBottom
            } else {
                Icon::ChevronTop
            },
            px(16.),
        ))
}

/// A card at `position` for what is more than a list of commands, which is a
/// [`ContextMenu`](crate::components::ContextMenu). A click outside or Escape
/// calls `on_dismiss`.
pub fn popover(
    id: impl Into<ElementId>,
    position: Point<Pixels>,
    corner: Anchor,
    width: Pixels,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    body: impl IntoElement,
) -> AnyElement {
    Popover {
        id: id.into(),
        position,
        corner,
        width,
        on_dismiss: Rc::new(on_dismiss),
        body: body.into_any_element(),
    }
    .into_any_element()
}

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
struct Popover {
    id: ElementId,
    position: Point<Pixels>,
    corner: Anchor,
    width: Pixels,
    on_dismiss: Dismiss,
    body: AnyElement,
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // A native player would draw over the popover.
        crate::plugin_page::cover();
        let theme = cx.theme().clone();
        if theme.cell.is_some() {
            let dismiss = self.on_dismiss;
            let body = div()
                .px(px(12.))
                .text_color(theme.foreground)
                .child(self.body);
            return PopoverSheet::new(self.id, body, move |window, cx| dismiss(window, cx))
                .into_any_element();
        }
        let (outside, escape) = (self.on_dismiss.clone(), self.on_dismiss);
        let upwards = matches!(
            self.corner,
            Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight
        );
        let card = v_flex()
            .id(self.id.clone())
            .occlude()
            .w(self.width)
            .p(px(8.))
            .rounded(radius::PANEL)
            .border_1()
            .border_color(theme.rim)
            .bg(theme.menu)
            .text_color(theme.foreground)
            .shadow(theme.shadow_2())
            .on_mouse_down_out(move |_, window, cx| outside(window, cx))
            .child(self.body);
        let card = close_on_escape(
            card,
            &self.id,
            move |window, cx| escape(window, cx),
            window,
            cx,
        );
        deferred(
            anchored()
                .position(self.position)
                .anchor(self.corner)
                .snap_to_window_with_margin(px(8.))
                .child(motion::appear(
                    card,
                    "popover-appears",
                    motion::QUICK,
                    if upwards { From::Below } else { From::Above },
                )),
        )
        .with_priority(2)
        .into_any_element()
    }
}

/// The title of a popover.
pub fn popover_title(title: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .px(px(8.))
        .py(px(4.))
        .text_size(fs(font_size::BODY))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(title.into())
}

/// A choice in a popover, with a check mark while it is the one in use.
pub fn choice_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = theme.list_hover;
    let row = h_flex()
        .id(id)
        .min_h(fs(32.))
        .when(on_phone(cx), |row| {
            row.min_h(px(crate::phone_model::TOUCH_TARGET))
        })
        .px(px(8.))
        .gap(px(8.))
        .rounded(radius::SMALL)
        .text_size(fs(font_size::BODY));
    focus::control(row, theme)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .children(checked.then(|| icon(Icon::Check, px(16.)).color(theme.primary)))
}
