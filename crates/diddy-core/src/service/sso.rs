//! Browser login with `m.login.sso`, the single sign-on of Matrix servers
//! that do not run OAuth 2.0 (Synapse with OpenID Connect providers, ...).
//!
//! It is driven like the OAuth login (see `oauth.rs`): [`Core::sso_begin`]
//! returns the URL to open, [`Core::sso_complete`] waits for the browser to
//! come back with a login token and signs in. Ending the wait is
//! [`Core::oauth_cancel`], which both flows share, so only one browser login is
//! ever in progress.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use matrix_sdk::Client;
use matrix_sdk::utils::UrlOrQuery;
use tracing::info;

use super::oauth::LoginStore;
use super::{Core, CoreFuture};
use crate::encryption;
use crate::oauth::{self, LOGIN_TIMEOUT, LoopbackListener, Redirect};
use crate::session::{self, StoredAuth, StoredSession};

#[derive(Clone, Debug)]
pub struct SsoLoginRequest {
    /// Server name (`example.org`) or URL (`https://example.org`).
    pub homeserver: String,
    /// The identity provider to sign in with ([`SsoProvider::id`]); `None` for
    /// a server whose sign-in page is the only one.
    ///
    /// [`SsoProvider::id`]: crate::oauth::SsoProvider::id
    pub provider: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SsoAuthorization {
    /// The server's sign-in page to open in the system browser.
    pub url: String,
}

/// A login that waits for the browser.
pub(super) struct PendingSso {
    attempt: u64,
    // The client goes first: it must release the store before the directory
    // is removed (Windows cannot delete open files).
    client: Client,
    store: LoginStore,
    passphrase: String,
    listener: LoopbackListener,
    state: String,
}

/// The URL the server sends the browser back to. Servers keep the query they
/// are given and add `loginToken`, so `state` ties the answer to this attempt.
fn redirect_url(listener: &LoopbackListener, state: &str) -> String {
    let mut url = listener.redirect_uri();
    url.query_pairs_mut().append_pair("state", state);
    url.to_string()
}

/// Largest provider logo we load; a button icon is a few kilobytes.
const MAX_ICON_BYTES: usize = 512 * 1024;
const ICON_TIMEOUT: Duration = Duration::from_secs(10);

impl Core {
    /// The logo of an identity provider ([`SsoProvider::icon_url`]). It is
    /// asked for before anyone is signed in, so this goes to the server
    /// directly instead of through a session.
    ///
    /// [`SsoProvider::icon_url`]: crate::oauth::SsoProvider::icon_url
    pub fn fetch_login_icon(&self, url: String) -> CoreFuture<Arc<Vec<u8>>> {
        self.run(async move {
            let url = reqwest::Url::parse(&url)?;
            ensure!(
                matches!(url.scheme(), "http" | "https"),
                "not a web address"
            );
            let response = reqwest::Client::builder()
                .timeout(ICON_TIMEOUT)
                .build()?
                .get(url)
                .send()
                .await?
                .error_for_status()?;
            ensure!(
                response
                    .content_length()
                    .is_none_or(|length| length <= MAX_ICON_BYTES as u64),
                "the logo is too large"
            );
            let bytes = response.bytes().await?;
            ensure!(bytes.len() <= MAX_ICON_BYTES, "the logo is too large");
            Ok(Arc::new(bytes.to_vec()))
        })
    }

    /// Prepares a browser login with `m.login.sso` and returns the URL to
    /// open, or `None` if it was cancelled in the meantime. A login that was
    /// started earlier and never finished is dropped.
    pub fn sso_begin(&self, request: SsoLoginRequest) -> CoreFuture<Option<SsoAuthorization>> {
        // Numbered here rather than in the task: a Cancel pressed after this
        // call must win even if the task has not started yet.
        let attempt = self.next_oauth_attempt();
        let core = self.clone();
        self.run(async move {
            tokio::select! {
                biased;
                () = core.oauth_superseded(attempt) => Ok(None),
                authorization = core.sso_begin_inner(attempt, request) => {
                    authorization.map(Some)
                }
            }
        })
    }

    /// Waits for the browser to deliver the login token of the login started
    /// by [`Core::sso_begin`] and signs in. Resolves to `false` if the login
    /// was cancelled with [`Core::oauth_cancel`].
    pub fn sso_complete(&self) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move { core.sso_complete_inner().await })
    }

    /// Drops the login of an attempt older than `attempt`, see
    /// [`Core::oauth_cancel`].
    pub(super) async fn cancel_sso(&self, attempt: u64) {
        let mut pending = self.inner.sso.lock().await;
        if pending
            .as_ref()
            .is_some_and(|pending| pending.attempt < attempt)
        {
            pending.take();
        }
    }

    async fn sso_begin_inner(
        &self,
        attempt: u64,
        request: SsoLoginRequest,
    ) -> Result<SsoAuthorization> {
        if self.inner.active.lock().await.is_some() {
            bail!("already logged in");
        }
        let homeserver = request.homeserver.trim();
        if homeserver.is_empty() {
            bail!("Enter a homeserver.");
        }
        // Replace an earlier attempt, and supersede a registration in progress.
        self.inner.oauth.lock().await.take();
        self.inner.sso.lock().await.take();
        self.inner.registration.lock().await.take();

        let store = LoginStore::create(&self.inner.paths.stores_dir())?;
        let passphrase = session::random_string(32);
        let client = Client::builder()
            .server_name_or_homeserver_url(homeserver)
            .sqlite_store(store.path(), Some(&passphrase))
            .handle_refresh_tokens()
            .with_encryption_settings(encryption::encryption_settings())
            .build()
            .await
            .context("homeserver not found")?;

        let listener = LoopbackListener::bind().await?;
        let state = session::random_string(32);
        let url = client
            .matrix_auth()
            .get_sso_login_url(
                &redirect_url(&listener, &state),
                request.provider.as_deref(),
            )
            .await
            .context("Could not start signing in.")?;

        let mut pending = self.inner.sso.lock().await;
        if *self.inner.oauth_attempt.borrow() == attempt {
            *pending = Some(PendingSso {
                attempt,
                client,
                store,
                passphrase,
                listener,
                state,
            });
        }
        Ok(SsoAuthorization { url })
    }

    async fn sso_complete_inner(&self) -> Result<bool> {
        let Some(pending) = self.inner.sso.lock().await.take() else {
            return Ok(false);
        };
        let (attempt, state) = (pending.attempt, pending.state);
        let (listener, passphrase) = (pending.listener, pending.passphrase);
        // Locals drop in reverse order, so the client releases the store
        // before the directory is removed.
        let store = pending.store;
        let client = pending.client;

        let redirect = tokio::select! {
            biased;
            () = self.oauth_superseded(attempt) => return Ok(false),
            redirect = tokio::time::timeout(
                LOGIN_TIMEOUT,
                listener.wait_with(&state, oauth::parse_sso_redirect),
            ) => redirect,
        };
        let query = match redirect {
            Ok(Ok(Redirect::Authorized { query })) => query,
            Ok(Ok(Redirect::Denied { .. })) => bail!("Signing in was declined in the browser."),
            Ok(Err(err)) => return Err(err),
            Err(_) => bail!("Signing in took too long. Try again."),
        };

        // A password sign-in supersedes registration, and the activation of
        // both is serialized through this lock.
        let mut registration = self.inner.registration.lock().await;
        registration.take();
        if self.inner.active.lock().await.is_some() {
            bail!("already logged in");
        }

        client
            .matrix_auth()
            .login_with_sso_callback(UrlOrQuery::Query(query))
            .context("The server did not send a login token.")?
            .initial_device_display_name(crate::DEVICE_DISPLAY_NAME)
            .request_refresh_token()
            .await
            .context("Signing in failed.")?;
        let session = client
            .matrix_auth()
            .session()
            .context("no session after login")?;
        let stored = StoredSession {
            homeserver: client.homeserver().to_string(),
            store_dir: store.path().to_path_buf(),
            store_passphrase: passphrase,
            session: StoredAuth::Matrix(session),
        };
        session::save(&self.inner.paths.session_file(), &stored)?;
        // The session owns the store from here on.
        let _ = store.keep();
        info!(?stored, "signed in with single sign-on");
        self.activate(client, stored).await?;
        Ok(true)
    }
}
