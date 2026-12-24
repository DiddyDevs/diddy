//! The browser half of OAuth login, shared by the login and register views.
//!
//! The core prepares the authorization URL and waits for the redirect; opening
//! the system browser is up to the UI (`cx.open_url`), so this helper does the
//! hand-over between the two core commands. It also looks up what the
//! homeserver in a form offers.

use std::time::Duration;

use diddy_core::{LoginOptions, OAuthLoginRequest, SsoLoginRequest};
use gpui::prelude::*;
use gpui::{App, Context, Div, ElementId, FontWeight, Hsla, SharedString, Task, div, px};

use crate::components::{Button, Spinner, v_flex};
use crate::state::AppState;

/// Typing in a homeserver field asks the server what it offers only after
/// a pause, so every keystroke does not cost a request.
pub(super) const DISCOVERY_DELAY: Duration = Duration::from_millis(600);

const WAITING_HINT: &str = diddy_i18n::t_mark!(
    "Finish signing in in your browser. Diddy continues here when you are done."
);

/// Asks the homeserver, after `delay`, what it offers, or why it cannot be
/// reached. Dropping the task drops the lookup, so a view that keeps only the
/// latest one never gets the answer for a server that was edited since.
pub(super) fn discover<V: 'static>(
    homeserver: String,
    delay: Duration,
    cx: &mut Context<V>,
    found: impl FnOnce(&mut V, Result<LoginOptions, String>, &mut Context<V>) + 'static,
) -> Task<()> {
    let core = AppState::global(cx).read(cx).core().clone();
    cx.spawn(async move |this, cx| {
        if !delay.is_zero() {
            cx.background_executor().timer(delay).await;
        }
        let options = core
            .login_options(homeserver)
            .await
            .map_err(|err| format!("{err:#}"));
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

/// How a browser login starts: through the server's OAuth 2.0 issuer, or
/// through `m.login.sso` with one identity provider (or the server's only
/// sign-in page when `None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BrowserLogin {
    OAuth,
    Sso(Option<String>),
}

/// One button of the login page that continues in the browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BrowserButton {
    pub login: BrowserLogin,
    pub label: String,
    /// The provider's logo, an `http(s)` URL.
    pub icon_url: Option<String>,
}

/// The browser buttons the login page shows, in order, like the previous
/// client's `SSOLogin`: a server with OAuth 2.0 gets the one "Continue with
/// SSO"; otherwise each `m.login.sso` identity provider gets "Continue with
/// {name}", and a server with a single unnamed sign-in page gets "Continue
/// with SSO" for it.
pub(super) fn browser_buttons(options: &LoginOptions) -> Vec<BrowserButton> {
    const GENERIC: &str = diddy_i18n::t_mark!("Continue with SSO");
    if options.oauth {
        return vec![BrowserButton {
            login: BrowserLogin::OAuth,
            label: diddy_i18n::text(GENERIC).to_owned(),
            icon_url: None,
        }];
    }
    if !options.sso {
        return Vec::new();
    }
    if options.sso_providers.is_empty() {
        return vec![BrowserButton {
            login: BrowserLogin::Sso(None),
            label: diddy_i18n::text(GENERIC).to_owned(),
            icon_url: None,
        }];
    }
    options
        .sso_providers
        .iter()
        .map(|provider| {
            let name = provider.name.trim();
            let name = if name.is_empty() { &provider.id } else { name };
            BrowserButton {
                login: BrowserLogin::Sso(Some(provider.id.clone())),
                label: diddy_i18n::t!("Continue with {{name}}", name = name),
                icon_url: provider.icon_url.clone(),
            }
        })
        .collect()
}

/// Whether the password form stays: unless the server is known to sign in
/// only through the browser, so that nothing is ever locked away.
pub(super) fn password_login_offered(options: Option<&LoginOptions>) -> bool {
    options.is_none_or(|options| options.password || !(options.oauth || options.sso))
}

/// [`start`] for `m.login.sso`, with the identity provider to sign in with.
pub(super) fn start_sso<V: 'static>(
    request: SsoLoginRequest,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, anyhow::Result<bool>, &mut Context<V>) + 'static,
) {
    let core = AppState::global(cx).read(cx).core().clone();
    // Asked for right here, so that a Cancel can only come after it.
    let begin = core.sso_begin(request);
    cx.spawn(async move |this, cx| {
        let result = async {
            let Some(authorization) = begin.await? else {
                return Ok(false);
            };
            cx.update(|cx| cx.open_url(&authorization.url));
            core.sso_complete().await
        }
        .await;
        this.update(cx, |this, cx| done(this, result, cx)).ok();
    })
    .detach();
}

/// Ends the wait of [`start`] or [`start_sso`]; its `done` callback then gets `Ok(false)`.
pub(super) fn cancel(cx: &mut App) {
    let cancel = AppState::global(cx).read(cx).core().oauth_cancel();
    crate::spawn_request(cx, async move {
        if let Err(err) = cancel.await {
            tracing::warn!("cancelling the browser login failed: {err:#}");
        }
    })
    .detach();
}

/// What a view shows while the browser is open: what happens and a way out.
pub(super) fn waiting(cancel_id: impl Into<ElementId>, hint_color: Hsla) -> Div {
    v_flex()
        .items_center()
        .gap(px(12.))
        .py(px(4.))
        .child(Spinner::new().size(px(28.)))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(diddy_i18n::t!("Waiting for your browser")),
        )
        .child(
            div()
                .text_size(crate::theme::fs(13.))
                .line_height(crate::theme::fs(18.))
                .text_center()
                .text_color(hint_color)
                .child(diddy_i18n::text(WAITING_HINT)),
        )
        .child(
            Button::new(cancel_id, diddy_i18n::t!("Cancel"))
                .secondary()
                .tall()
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
    use diddy_core::SsoProvider;

    fn options(oauth: bool, sso: bool, password: bool, providers: &[(&str, &str)]) -> LoginOptions {
        LoginOptions {
            oauth,
            sso,
            password,
            sso_providers: providers
                .iter()
                .map(|(id, name)| SsoProvider {
                    id: (*id).to_owned(),
                    name: (*name).to_owned(),
                    icon_url: Some(format!("https://example.org/{id}.png")),
                })
                .collect(),
            ..LoginOptions::default()
        }
    }

    fn labels(options: &LoginOptions) -> Vec<String> {
        browser_buttons(options)
            .into_iter()
            .map(|button| button.label)
            .collect()
    }

    #[test]
    fn oauth_servers_get_one_generic_button() {
        let options = options(true, true, false, &[("github", "GitHub")]);
        let buttons = browser_buttons(&options);
        assert_eq!(buttons.len(), 1);
        assert_eq!(buttons[0].login, BrowserLogin::OAuth);
        assert_eq!(buttons[0].label, "Continue with SSO");
    }

    #[test]
    fn each_identity_provider_gets_its_own_button_in_order() {
        let options = options(
            false,
            true,
            true,
            &[("gitlab", "GitLab"), ("github", "GitHub")],
        );
        assert_eq!(
            labels(&options),
            ["Continue with GitLab", "Continue with GitHub"]
        );
        let buttons = browser_buttons(&options);
        assert_eq!(buttons[1].login, BrowserLogin::Sso(Some("github".into())));
        assert_eq!(
            buttons[1].icon_url.as_deref(),
            Some("https://example.org/github.png")
        );
    }

    #[test]
    fn a_provider_without_a_name_is_called_by_its_id() {
        let options = options(false, true, true, &[("oidc-corp", "  ")]);
        assert_eq!(labels(&options), ["Continue with oidc-corp"]);
    }

    #[test]
    fn a_single_unnamed_sign_in_page_gets_the_generic_button() {
        let buttons = browser_buttons(&options(false, true, true, &[]));
        assert_eq!(buttons.len(), 1);
        assert_eq!(buttons[0].login, BrowserLogin::Sso(None));
        assert_eq!(buttons[0].label, "Continue with SSO");
    }

    #[test]
    fn password_only_servers_get_no_browser_button() {
        assert!(browser_buttons(&options(false, false, true, &[])).is_empty());
    }

    #[test]
    fn the_password_form_goes_only_for_browser_only_servers() {
        assert!(password_login_offered(None));
        assert!(password_login_offered(Some(&options(
            false,
            false,
            true,
            &[]
        ))));
        assert!(password_login_offered(Some(&options(
            true,
            false,
            true,
            &[]
        ))));
        assert!(!password_login_offered(Some(&options(
            true,
            false,
            false,
            &[]
        ))));
        assert!(!password_login_offered(Some(&options(
            false,
            true,
            false,
            &[]
        ))));
        // A server that lists nothing still gets a form, which then shows
        // the server's own error.
        assert!(password_login_offered(Some(&options(
            false,
            false,
            false,
            &[]
        ))));
    }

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
