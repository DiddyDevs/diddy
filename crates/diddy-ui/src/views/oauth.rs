//! The browser half of OAuth login, shared by the login and register views.
//!
//! The core prepares the authorization URL and waits for the redirect; opening
//! the system browser is up to the UI (`cx.open_url`), so this helper does the
//! hand-over between the two core commands and keeps track of the wait
//! ([`BrowserWait`]). It also looks up what the homeserver in a form offers.

use std::time::Duration;

use diddy_core::{LoginOptions, OAuthLoginRequest, SsoLoginRequest};
use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Context, Div, ElementId, FontWeight, Hsla, SharedString, Subscription, Task,
    Window, div, px,
};

use crate::components::{Button, Spinner, h_flex, v_flex};
use crate::state::AppState;

/// Typing in a homeserver field asks the server what it offers only after
/// a pause, so every keystroke does not cost a request.
pub(super) const DISCOVERY_DELAY: Duration = Duration::from_millis(600);

const WAITING_HINT: &str = diddy_i18n::t_mark!(
    "Finish signing in in your browser. Diddy continues here when you are done."
);

/// The wait for a browser login as a view sees it.
///
/// A sign-in page in the system browser reports nothing when it is closed. So
/// once the user comes back to Diddy while the login still waits, the view asks
/// whether they closed it. The login itself goes on meanwhile: they may only
/// have come to look something up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct BrowserWait {
    attempt: Option<Attempt>,
    /// The window does not have the focus. Followed even while no login
    /// waits, for a browser that opens when the user is already elsewhere.
    inactive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Attempt {
    /// The sign-in page, once the homeserver has answered.
    url: Option<String>,
    /// The window was without focus since the page was last opened.
    left: bool,
}

impl BrowserWait {
    /// A login starts, unless one is waiting already.
    pub(super) fn begin(&mut self) -> bool {
        if self.is_waiting() {
            return false;
        }
        self.attempt = Some(Attempt {
            url: None,
            left: false,
        });
        true
    }

    pub(super) fn is_waiting(&self) -> bool {
        self.attempt.is_some()
    }

    /// The browser is being opened at `url`.
    pub(super) fn opened(&mut self, url: String) {
        if let Some(attempt) = &mut self.attempt {
            attempt.url = Some(url);
            attempt.left = self.inactive;
        }
    }

    fn window_activated(&mut self, active: bool) {
        self.inactive = !active;
        if let Some(attempt) = &mut self.attempt {
            attempt.left |= !active;
        }
    }

    /// The page to open once more, which also takes the question back.
    fn reopen(&mut self) -> Option<String> {
        let attempt = self.attempt.as_mut()?;
        attempt.left = false;
        attempt.url.clone()
    }

    /// The login is over, however it went.
    pub(super) fn ended(&mut self) {
        self.attempt = None;
    }

    fn url(&self) -> Option<&str> {
        self.attempt.as_ref()?.url.as_deref()
    }

    /// Whether to ask if the page was closed: the user was away from Diddy
    /// after the browser opened and is here again.
    fn came_back(&self) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|attempt| attempt.url.is_some() && attempt.left && !self.inactive)
    }
}

/// A view with a browser login.
pub(super) trait BrowserView: 'static {
    fn browser_wait(&mut self) -> &mut BrowserWait;
}

/// Tells the view's [`BrowserWait`] when the window loses and gets the focus.
/// The view has to keep the subscription.
pub(super) fn watch_window<V: BrowserView>(
    window: &mut Window,
    cx: &mut Context<V>,
) -> Subscription {
    cx.observe_window_activation(window, |this, window, cx| {
        this.browser_wait()
            .window_activated(window.is_window_active());
        cx.notify();
    })
}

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
/// The view has to [`BrowserWait::begin`] first.
pub(super) fn start<V: BrowserView>(
    request: OAuthLoginRequest,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, anyhow::Result<bool>, &mut Context<V>) + 'static,
) {
    let core = AppState::global(cx).read(cx).core().clone();
    // Asked for right here, so that a Cancel can only come after it.
    let begin = core.oauth_begin(request);
    follow(
        async move { Ok(begin.await?.map(|authorization| authorization.url)) },
        move || core.oauth_complete(),
        cx,
        done,
    );
}

/// What [`start`] and [`start_sso`] share: opens the page `begin` answers
/// with, then waits for `complete`.
fn follow<V: BrowserView, F: Future<Output = anyhow::Result<bool>>>(
    begin: impl Future<Output = anyhow::Result<Option<String>>> + 'static,
    complete: impl FnOnce() -> F + 'static,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, anyhow::Result<bool>, &mut Context<V>) + 'static,
) {
    #[cfg(target_family = "wasm")]
    let tab = browser::open();
    cx.spawn(async move |this, cx| {
        let result = async {
            let result = begin.await;
            #[cfg(target_family = "wasm")]
            browser::navigate(&tab, result.as_ref().ok().and_then(|url| url.as_deref()))
                .map_err(|_| anyhow::anyhow!("Cannot open the sign-in page"))?;
            let Some(url) = result? else {
                return Ok(false);
            };
            // Noted before the browser opens, which takes the focus away.
            this.update(cx, |this, cx| {
                this.browser_wait().opened(url.clone());
                cx.notify();
            })
            .ok();
            #[cfg(not(target_family = "wasm"))]
            cx.update(|cx| cx.open_url(&url));
            complete().await
        }
        .await;
        this.update(cx, |this, cx| {
            this.browser_wait().ended();
            done(this, result, cx);
            cx.notify();
        })
        .ok();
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
pub(super) fn start_sso<V: BrowserView>(
    request: SsoLoginRequest,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, anyhow::Result<bool>, &mut Context<V>) + 'static,
) {
    let core = AppState::global(cx).read(cx).core().clone();
    // Asked for right here, so that a Cancel can only come after it.
    let begin = core.sso_begin(request);
    follow(
        async move { Ok(begin.await?.map(|authorization| authorization.url)) },
        move || core.sso_complete(),
        cx,
        done,
    );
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

/// The words of [`waiting_for`] that say what the page is for.
pub(super) struct WaitingTexts {
    pub hint: &'static str,
    /// The button that opens the page.
    pub open: &'static str,
}

/// [`waiting_for`] a browser sign-in.
pub(super) fn waiting<V: BrowserView>(
    wait: &BrowserWait,
    reopen_id: impl Into<ElementId>,
    cancel_id: impl Into<ElementId>,
    hint_color: Hsla,
    cx: &Context<V>,
) -> Div {
    waiting_for(
        wait,
        reopen_id,
        cancel_id,
        hint_color,
        WaitingTexts {
            hint: diddy_i18n::text(WAITING_HINT),
            open: diddy_i18n::t!("Open the browser again"),
        },
        |_, _, cx| cancel(cx),
        cx,
    )
}

/// What a view shows while the browser is open: what happens, the page once
/// more and a way out. The page is always offered, because on some desktops
/// the focus never leaves Diddy.
pub(super) fn waiting_for<V: BrowserView>(
    wait: &BrowserWait,
    reopen_id: impl Into<ElementId>,
    cancel_id: impl Into<ElementId>,
    hint_color: Hsla,
    texts: WaitingTexts,
    on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &Context<V>,
) -> Div {
    let came_back = wait.came_back();
    let (title, hint) = if came_back {
        (
            diddy_i18n::t!("Did you close the page?"),
            diddy_i18n::t!(
                "Open it again to carry on there, or cancel. Diddy keeps waiting in the meantime."
            ),
        )
    } else {
        (diddy_i18n::t!("Waiting for your browser"), texts.hint)
    };
    let reopen = wait.url().is_some().then(|| {
        let button = Button::new(reopen_id, texts.open)
            .tall()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(url) = this.browser_wait().reopen() {
                    cx.open_url(&url);
                }
                cx.notify();
            }));
        if came_back {
            button.primary()
        } else {
            button.secondary()
        }
    });
    v_flex()
        .items_center()
        .gap(px(12.))
        .py(px(4.))
        .child(Spinner::new().size(px(28.)))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_center()
                .child(title),
        )
        .child(
            div()
                .text_size(crate::theme::fs(13.))
                .line_height(crate::theme::fs(18.))
                .text_center()
                .text_color(hint_color)
                .child(hint),
        )
        .child(
            // On a phone the second button goes below the first.
            h_flex()
                .flex_wrap()
                .justify_center()
                .gap(px(8.))
                .children(reopen)
                .child(
                    Button::new(cancel_id, diddy_i18n::t!("Cancel"))
                        .secondary()
                        .tall()
                        .on_click(on_cancel),
                ),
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
mod spec;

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

    /// A wait whose browser has been opened.
    fn open_wait() -> BrowserWait {
        let mut wait = BrowserWait::default();
        assert!(wait.begin());
        wait.opened("https://example.org/auth".into());
        wait
    }

    #[test]
    fn coming_back_to_diddy_asks_whether_the_page_was_closed() {
        let mut wait = open_wait();
        assert!(!wait.came_back());
        wait.window_activated(false);
        assert!(!wait.came_back());
        wait.window_activated(true);
        assert!(wait.came_back());
    }

    #[test]
    fn an_activation_without_having_left_asks_nothing() {
        let mut wait = open_wait();
        wait.window_activated(true);
        assert!(!wait.came_back());
    }

    #[test]
    fn leaving_before_the_page_is_known_does_not_count() {
        let mut wait = BrowserWait::default();
        wait.begin();
        wait.window_activated(false);
        wait.window_activated(true);
        assert!(!wait.came_back());
        assert_eq!(wait.url(), None);
        wait.opened("https://example.org/auth".into());
        assert!(!wait.came_back());
    }

    #[test]
    fn a_browser_opened_while_away_asks_on_return() {
        let mut wait = BrowserWait::default();
        wait.begin();
        wait.window_activated(false);
        wait.opened("https://example.org/auth".into());
        wait.window_activated(true);
        assert!(wait.came_back());
    }

    #[test]
    fn opening_the_page_again_goes_back_to_waiting() {
        let mut wait = open_wait();
        wait.window_activated(false);
        wait.window_activated(true);
        assert_eq!(wait.reopen().as_deref(), Some("https://example.org/auth"));
        assert!(!wait.came_back());
        assert!(wait.is_waiting());
    }

    #[test]
    fn an_ended_login_leaves_nothing_for_the_next() {
        let mut wait = open_wait();
        assert!(!wait.begin());
        wait.window_activated(false);
        wait.ended();
        wait.window_activated(true);
        assert!(!wait.is_waiting() && !wait.came_back());
        assert_eq!(wait.reopen(), None);
        assert!(wait.begin());
        assert_eq!(wait.url(), None);
        assert!(!wait.came_back());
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

#[cfg(target_family = "wasm")]
mod browser {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name=diddyLoginTab)]
        pub fn open() -> JsValue;
        #[wasm_bindgen(catch,js_name=diddyNavigate)]
        pub fn navigate(tab: &JsValue, url: Option<&str>) -> Result<(), JsValue>;
    }
}
