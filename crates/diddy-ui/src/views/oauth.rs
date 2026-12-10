//! The browser half of OAuth login, shared by the login and register views.
//!
//! The core prepares the authorization URL and waits for the redirect; opening
//! the system browser is up to the UI (`cx.open_url`), so this helper does the
//! hand-over between the two core commands. It also looks up what the
//! homeserver in a form offers.

use std::time::Duration;

use diddy_core::{LoginOptions, OAuthLoginRequest};
use gpui::prelude::*;
use gpui::{App, Context, Div, ElementId, Hsla, SharedString, Task, div, px};

use crate::components::{Button, v_flex};
use crate::state::AppState;

/// Typing in a homeserver field asks the server what it offers only after
/// a pause, so every keystroke does not cost a request.
pub(super) const DISCOVERY_DELAY: Duration = Duration::from_millis(600);

const WAITING_HINT: &str =
    "Finish signing in in your browser. Diddy continues here when you are done.";

/// Asks the homeserver, after `delay`, what it offers; `None` if it cannot be
/// reached. Dropping the task drops the lookup, so a view that keeps only the
/// latest one never gets the answer for a server that was edited since.
pub(super) fn discover<V: 'static>(
    homeserver: String,
    delay: Duration,
    cx: &mut Context<V>,
    found: impl FnOnce(&mut V, Option<LoginOptions>, &mut Context<V>) + 'static,
) -> Task<()> {
    let core = AppState::global(cx).read(cx).core().clone();
    cx.spawn(async move |this, cx| {
        if !delay.is_zero() {
            cx.background_executor().timer(delay).await;
        }
        let options = core.login_options(homeserver).await.ok();
        this.update(cx, |this, cx| found(this, options, cx)).ok();
    })
}

/// Starts a browser login, opens the browser, and calls `done` when it ends:
/// `Ok(true)` signed in, `Ok(false)` cancelled, `Err` with a message to show.
pub(super) fn start<V: 'static>(
    request: OAuthLoginRequest,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, anyhow::Result<bool>, &mut Context<V>) + 'static,
) {
    let core = AppState::global(cx).read(cx).core().clone();
    // Asked for right here, so that a Cancel can only come after it.
    let begin = core.oauth_begin(request);
    cx.spawn(async move |this, cx| {
        let result = async {
            let Some(authorization) = begin.await? else {
                return Ok(false);
            };
            cx.update(|cx| cx.open_url(&authorization.url));
            core.oauth_complete().await
        }
        .await;
        this.update(cx, |this, cx| done(this, result, cx)).ok();
    })
    .detach();
}

/// Ends the wait of [`start`]; its `done` callback then gets `Ok(false)`.
pub(super) fn cancel(cx: &mut App) {
    let cancel = AppState::global(cx).read(cx).core().oauth_cancel();
    cx.background_spawn(async move {
        if let Err(err) = cancel.await {
            tracing::warn!("cancelling the browser login failed: {err:#}");
        }
    })
    .detach();
}

/// What a view shows while the browser is open: a hint and a way out.
pub(super) fn waiting(cancel_id: impl Into<ElementId>, hint_color: Hsla) -> Div {
    v_flex()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(13.))
                .text_color(hint_color)
                .child(WAITING_HINT),
        )
        .child(
            Button::new(cancel_id, "Cancel")
                .secondary()
                .large()
                .on_click(|_, _, cx| cancel(cx)),
        )
}

/// "matrix.org" for `https://matrix.org/`, for button labels.
pub(super) fn server_label(homeserver: &str) -> SharedString {
    let host = homeserver
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    SharedString::from(host.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_drop_scheme_and_trailing_slash() {
        assert_eq!(server_label("matrix.org").as_ref(), "matrix.org");
        assert_eq!(
            server_label(" https://matrix.example.org/ ").as_ref(),
            "matrix.example.org"
        );
        assert_eq!(
            server_label("http://localhost:8008").as_ref(),
            "localhost:8008"
        );
    }
}
