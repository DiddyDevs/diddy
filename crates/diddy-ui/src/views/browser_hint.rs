//! The hint that a browser can show notifications, once, with the other notices of the
//! workspace: nobody looks for that switch in the settings.

use gpui::prelude::*;
use gpui::{AnyElement, App, Div, Window, div, px, relative};

use super::onboarding::GuideAhead;
use crate::browser_alerts_model::{Moment, hints};
use crate::browser_notifications;
use crate::components::{Button, focus, h_flex};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs};

fn wanted(state: &AppState, window: &Window, cx: &App) -> bool {
    let settings = prefs::get(cx);
    hints(Moment {
        access: browser_notifications::access(),
        enabled: settings.show_notifications,
        answered: settings.browser_alerts_asked,
        chats_listed: !state.rooms.is_empty(),
        dialog_open: focus::in_dialog(window)
            || cx.try_global::<GuideAhead>().is_none_or(|guide| guide.0),
    })
}

/// Either button answers it for good.
fn answered(cx: &mut App) {
    prefs::edit(cx, |s| s.browser_alerts_asked = true);
}

fn content(row: Div) -> Div {
    row.flex_none()
        .flex_wrap()
        .justify_center()
        .gap(px(8.))
        .child(
            div()
                .min_w_0()
                .child(diddy_i18n::t!("Get notified about new messages")),
        )
        .child(
            Button::new("browser-hint-on", diddy_i18n::t!("Turn On"))
                .primary()
                .on_click(|_, _, cx| {
                    browser_notifications::ask(cx);
                    answered(cx);
                }),
        )
        .child(
            Button::new("browser-hint-later", diddy_i18n::t!("Not Now"))
                .secondary()
                .on_click(|_, _, cx| answered(cx)),
        )
}

/// A slim bar above the app, on a computer.
pub(super) fn bar(state: &AppState, window: &Window, cx: &App) -> Option<Div> {
    if !wanted(state, window, cx) {
        return None;
    }
    let theme = cx.theme();
    Some(content(
        h_flex()
            .px(px(12.))
            .py(px(6.))
            .border_b_1()
            .border_color(theme.border)
            .text_size(fs(font_size::CAPTION)),
    ))
}

/// The same over the tabs of a phone.
pub(super) fn pill(state: &AppState, window: &Window, cx: &App) -> Option<AnyElement> {
    if !wanted(state, window, cx) {
        return None;
    }
    let theme = cx.theme();
    let pill = h_flex()
        // A tap is for the hint, not for the room under it as well.
        .occlude()
        .mx_auto()
        .mb(px(8.))
        .max_w(relative(0.9))
        .px(px(14.))
        .py(px(8.))
        .rounded(px(18.))
        .bg(theme.cell.unwrap_or(theme.surface_variant))
        .text_size(px(13.));
    Some(content(pill).into_any_element())
}
