use diddy_core::SyncState;
use gpui::prelude::*;
use gpui::{Action, AnyElement, App, Div, FontWeight, div, px, relative};

use super::connections::OpenConnectionsMenu;
use super::security::AskToLogOut;
use crate::components::press::press_mark;
use crate::components::{focus, h_flex, icon};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// The colour of the dot before the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Nothing is wrong yet.
    Neutral,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Banner {
    pub text: &'static str,
    pub tone: Tone,
    /// Offer the Connections button, to try another account or server.
    pub connections: bool,
}

/// The banner for a sync state, `None` while the sync runs. None either for an
/// expired session: its sync is stopped on purpose, and the bar that says so is
/// the one to read.
pub fn banner(sync: &SyncState, expired: bool) -> Option<Banner> {
    if expired {
        return None;
    }
    let (text, tone, connections) = match sync {
        SyncState::Running => return None,
        SyncState::Idle => (diddy_i18n::t!("Connecting..."), Tone::Neutral, false),
        SyncState::Offline => (
            diddy_i18n::t!("Connection lost – trying again …"),
            Tone::Warning,
            true,
        ),
        SyncState::Error(_) => (
            diddy_i18n::t!("Homeserver unreachable"),
            Tone::Critical,
            true,
        ),
    };
    Some(Banner {
        text,
        tone,
        connections,
    })
}

fn dot(tone: Tone, theme: &Theme) -> gpui::Hsla {
    match tone {
        Tone::Neutral => theme.foreground.opacity(0.45),
        Tone::Warning => theme.warning,
        Tone::Critical => theme.danger,
    }
}

/// A slim bar above the app while the sync does not run.
pub(super) fn render(sync: &SyncState, expired: bool, cx: &App) -> Option<Div> {
    let banner = banner(sync, expired)?;
    let theme = cx.theme();
    let hover = theme.list_hover;
    let connections = banner.connections.then(|| {
        let button = h_flex()
            .id("sync-connections")
            .h(fs(22.))
            .px(px(8.))
            .gap(px(4.))
            .rounded(radius::SMALL)
            .cursor_pointer()
            .text_color(theme.foreground)
            .font_weight(FontWeight::SEMIBOLD)
            .hover(move |el| el.bg(hover))
            .on_click(|_, window, cx| window.dispatch_action(OpenConnectionsMenu.boxed_clone(), cx))
            .child(icon(Icon::Link, px(14.)))
            .child(diddy_i18n::t!("Connections"));
        focus::control(button, theme)
    });
    Some(
        h_flex()
            .flex_none()
            .justify_center()
            .gap(px(8.))
            .min_h(fs(28.))
            .border_b_1()
            .border_color(theme.border)
            // It lies on the window's own colour, which lets the most of the desktop through.
            .when(theme.sees_through(), |bar| {
                bar.bg(theme.solid(theme.window_bg))
            })
            .text_color(theme.muted_foreground)
            .text_size(fs(font_size::CAPTION))
            .line_height(fs(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(
                div()
                    .size(px(8.))
                    .flex_none()
                    .rounded_full()
                    .bg(dot(banner.tone, theme)),
            )
            .child(banner.text)
            .children(connections),
    )
}

/// The bar above the app when the server does not know the session any more.
/// Nothing works until one has signed in again, so the way there is in it.
pub(super) fn expired(cx: &App) -> Div {
    let theme = cx.theme();
    let log_out = h_flex()
        .id("expired-log-out")
        .flex_none()
        .h(fs(26.))
        .px(px(10.))
        .rounded(radius::SMALL)
        .cursor_pointer()
        .bg(theme.danger_foreground)
        .text_color(theme.danger)
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .hover(|el| el.opacity(0.9))
        .on_click(|_, window, cx| window.dispatch_action(AskToLogOut.boxed_clone(), cx))
        .child(diddy_i18n::t!("Log Out"));
    h_flex()
        .flex_none()
        .gap(px(12.))
        .px_4()
        .py_2()
        .bg(theme.danger)
        .text_color(theme.danger_foreground)
        .child(div().min_w_0().child(diddy_i18n::t!(
            "Your session has expired. Sign out and sign in again."
        )))
        .child(focus::control(log_out, theme))
}

/// The same over the tabs of a phone: a bar above would push all screens down under the notch.
pub(super) fn on_phone(sync: &SyncState, expired: bool, cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    let (text, color, leads_to): (_, _, Option<Box<dyn Action>>) = if expired {
        let text = diddy_i18n::t!("Your session has expired. Sign out and sign in again.");
        (text, theme.danger, Some(Box::new(AskToLogOut)))
    } else {
        let banner = banner(sync, expired)?;
        let connections = banner
            .connections
            .then(|| OpenConnectionsMenu.boxed_clone());
        (banner.text, dot(banner.tone, theme), connections)
    };
    let row = h_flex()
        .id("sync-notice")
        .relative()
        // A tap is for the notice, not for the room under it as well.
        .occlude()
        .flex_none()
        .mx_auto()
        .mb(px(8.))
        .max_w(relative(0.9))
        .gap(px(8.))
        .px(px(14.))
        .py(px(8.))
        .rounded(px(18.))
        .bg(theme.cell.unwrap_or(theme.surface_variant))
        .text_size(px(13.))
        .line_height(px(18.))
        .text_color(theme.muted_foreground)
        .child(div().flex_none().size(px(8.)).rounded_full().bg(color))
        .child(div().min_w_0().child(text));
    Some(if let Some(action) = leads_to {
        row.child(icon(Icon::ChevronRight, px(14.)))
            .child(press_mark(theme))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            .into_any_element()
    } else {
        row.into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_banner_while_the_sync_runs() {
        assert_eq!(banner(&SyncState::Running, false), None);
    }

    #[test]
    fn an_expired_session_has_no_banner_of_the_sync() {
        for sync in [
            SyncState::Idle,
            SyncState::Running,
            SyncState::Offline,
            SyncState::Error("refused".into()),
        ] {
            assert_eq!(banner(&sync, true), None);
        }
    }

    #[test]
    fn every_stopped_state_has_its_wording_and_colour() {
        let connecting = banner(&SyncState::Idle, false).unwrap();
        assert_eq!(
            (connecting.text, connecting.tone, connecting.connections),
            ("Connecting...", Tone::Neutral, false)
        );
        let lost = banner(&SyncState::Offline, false).unwrap();
        assert_eq!(
            (lost.text, lost.tone, lost.connections),
            ("Connection lost – trying again …", Tone::Warning, true)
        );
        let error = banner(&SyncState::Error("timeout".into()), false).unwrap();
        assert_eq!(
            (error.text, error.tone, error.connections),
            ("Homeserver unreachable", Tone::Critical, true)
        );
    }
}
