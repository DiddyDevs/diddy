//! The mark on a message whose sender the encryption does not vouch for, and
//! the line about it in the message's menu.

use diddy_core::{TrustSeverity, TrustWarning};
use gpui::prelude::*;
use gpui::{AnyElement, App, ClickEvent, ElementId, Role, SharedString, Window, div, px};

use crate::components::{Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{Theme, font_size, fs};

/// The mark of a message, if `warning` is one that messages carry. A click or
/// tap opens the message's menu, which says why: a finger does not hover.
pub fn mark(
    id: ElementId,
    warning: Option<TrustWarning>,
    phone: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    let warning = warning.filter(|warning| warning.marks_message())?;
    let text = SharedString::from(warning.reason.text());
    let tip = text.clone();
    let button = div()
        .id(id)
        .flex_none()
        // One line of text high, so that the row does not grow.
        .size(fs(22.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .role(Role::Button)
        .aria_label(text)
        .cursor_pointer()
        .when(!phone, |el| {
            el.tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        })
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
        .child(icon(Icon::Warning, px(14.)).color(theme.danger));
    Some(focus::control(button, theme).into_any_element())
}

/// The mark of a message that is shown away from its timeline: in a quote, a
/// search result, …. A click there leads to the message, so this only names the
/// reason to a mouse and to a screen reader.
pub fn sign(id: ElementId, warning: Option<TrustWarning>, theme: &Theme) -> Option<AnyElement> {
    let warning = warning.filter(|warning| warning.marks_message())?;
    let text = SharedString::from(warning.reason.text());
    let tip = text.clone();
    Some(
        div()
            .id(id)
            .flex_none()
            .role(Role::Image)
            .aria_label(text)
            .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
            .child(icon(Icon::Warning, px(14.)).color(theme.danger))
            .into_any_element(),
    )
}

/// `body` with the mark right after it.
pub fn beside(body: AnyElement, mark: Option<AnyElement>) -> AnyElement {
    let Some(mark) = mark else {
        return body;
    };
    h_flex()
        .items_start()
        .min_w_0()
        .gap(px(6.))
        .child(v_flex().min_w_0().child(body))
        .child(mark)
        .into_any_element()
}

/// The explanation at the top of a message's menu, for grey warnings too.
pub fn menu_note(warning: TrustWarning, theme: &Theme) -> AnyElement {
    let (glyph, color) = match warning.severity {
        TrustSeverity::Red => (Icon::Warning, theme.danger),
        TrustSeverity::Grey => (Icon::Info, theme.muted_foreground),
    };
    h_flex()
        .max_w(px(260.))
        .items_start()
        .gap(px(8.))
        .px(px(8.))
        .py(px(4.))
        .text_size(fs(font_size::CAPTION))
        .line_height(fs(16.))
        .text_color(color)
        .child(icon(glyph, px(14.)).color(color))
        .child(div().min_w_0().child(warning.reason.text()))
        .into_any_element()
}
