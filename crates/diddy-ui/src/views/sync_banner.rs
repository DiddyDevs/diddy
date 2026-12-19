//! The strip across the top of the window while the sync is not running, as
//! in the previous client (`app/pages/client/SyncStatus.tsx`): green while
//! connecting, amber while the connection is lost and retried, red when the
//! homeserver cannot be reached, each with a line in its colour below.

use diddy_core::SyncState;
use gpui::prelude::*;
use gpui::{Action as _, App, Div, div, px};

use super::connections::OpenConnectionsMenu;
use crate::components::{h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size};

/// The colour of the strip: folds' `Success`, `Warning` and `Critical`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Success,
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

/// The banner for a sync state, `None` while the sync runs.
pub fn banner(sync: &SyncState) -> Option<Banner> {
    let (text, tone, connections) = match sync {
        SyncState::Running => return None,
        SyncState::Idle => ("Connecting...", Tone::Success, false),
        SyncState::Offline => ("Connection lost – trying again …", Tone::Warning, true),
        SyncState::Error(_) => ("Homeserver unreachable", Tone::Critical, true),
    };
    Some(Banner {
        text,
        tone,
        connections,
    })
}

/// Fill, text and line colour of a tone.
fn colors(tone: Tone, theme: &Theme) -> (gpui::Hsla, gpui::Hsla, gpui::Hsla) {
    match tone {
        Tone::Success => (
            theme.success_container,
            theme.success_on_container,
            theme.success_line,
        ),
        Tone::Warning => (
            theme.warning_container,
            theme.warning_on_container,
            theme.warning_line,
        ),
        Tone::Critical => (
            theme.critical_container,
            theme.critical_on_container,
            theme.critical_line,
        ),
    }
}

pub(super) fn render(sync: &SyncState, cx: &App) -> Option<Div> {
    let banner = banner(sync)?;
    let theme = cx.theme();
    let (fill, text, line) = colors(banner.tone, theme);
    let hover = text.opacity(0.1);
    Some(
        v_flex()
            .flex_none()
            .child(
                h_flex()
                    .justify_center()
                    .gap(px(8.))
                    .py(px(4.))
                    .min_h(px(24.))
                    .bg(fill)
                    .text_color(text)
                    .text_size(px(font_size::CAPTION))
                    .line_height(px(16.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(banner.text)
                    .when(banner.connections, |el| {
                        el.child(
                            h_flex()
                                .id("sync-connections")
                                .h(px(24.))
                                .px(px(8.))
                                .gap(px(4.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .font_weight(gpui::FontWeight::NORMAL)
                                .hover(move |el| el.bg(hover))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(OpenConnectionsMenu.boxed_clone(), cx)
                                })
                                .child(icon(Icon::Link, px(16.)))
                                .child("Connections"),
                        )
                    }),
            )
            .child(div().h(px(1.)).bg(line)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_banner_while_the_sync_runs() {
        assert_eq!(banner(&SyncState::Running), None);
    }

    #[test]
    fn states_use_the_previous_clients_wording_and_colours() {
        let connecting = banner(&SyncState::Idle).unwrap();
        assert_eq!(
            (connecting.text, connecting.tone, connecting.connections),
            ("Connecting...", Tone::Success, false)
        );
        let lost = banner(&SyncState::Offline).unwrap();
        assert_eq!(
            (lost.text, lost.tone, lost.connections),
            ("Connection lost – trying again …", Tone::Warning, true)
        );
        let error = banner(&SyncState::Error("timeout".into())).unwrap();
        assert_eq!(
            (error.text, error.tone, error.connections),
            ("Homeserver unreachable", Tone::Critical, true)
        );
    }
}
