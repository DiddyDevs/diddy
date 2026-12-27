//! Browser login with OAuth 2.0 (MSC3861): discovery, the authorization code
//! flow with a loopback redirect, and the account management link.
//!
//! The UI drives it in two steps so that opening the system browser stays a
//! UI concern: [`Core::oauth_begin`] prepares everything and returns the URL,
//! the UI opens it, and [`Core::oauth_complete`] waits for the browser to come
//! back and signs in. [`Core::oauth_cancel`] ends the wait from the Cancel
//! button.

use std::path::{Path, PathBuf};
#[cfg(not(target_family = "wasm"))]
use std::time::Duration;

use anyhow::{Context, Result, bail};
use matrix_sdk::Client;
use matrix_sdk::authentication::oauth::error::OAuthDiscoveryError;
use matrix_sdk::authentication::oauth::{ClientRegistrationData, CsrfToken, OAuthError};
use matrix_sdk::ruma::api::client::discovery::get_authorization_server_metadata::v1::Prompt;
use matrix_sdk::utils::UrlOrQuery;
use tracing::{info, warn};

use super::{Core, CoreFuture};
use crate::encryption;
use crate::oauth::{self, ClientIds, LOGIN_TIMEOUT, LoginOptions, LoopbackListener, Redirect};
use crate::session::{self, StoredAuth, StoredSession};

#[derive(Clone, Debug)]
pub struct OAuthLoginRequest {
    /// Server name (`matrix.org`) or URL (`https://matrix.org`).
    pub homeserver: String,
    /// Ask the issuer for its sign-up form (`prompt=create`).
    pub create_account: bool,
}

#[derive(Clone, Debug)]
pub struct OAuthAuthorization {
    /// The issuer's page to open in the system browser.
    pub url: String,
}

/// A login that waits for the browser.
pub(super) struct PendingOAuth {
    attempt: u64,
    // The client goes first: it must release the store before the directory
    // is removed (Windows cannot delete open files).
    client: Client,
    store: LoginStore,
    passphrase: String,
    listener: LoopbackListener,
    state: CsrfToken,
    issuer: String,
    /// The client id was remembered from an earlier login.
    reused_client_id: bool,
}

impl Core {
    /// What the homeserver offers on its login screen. Only fails if the
    /// homeserver cannot be found at all.
    pub fn login_options(&self, homeserver: String) -> CoreFuture<LoginOptions> {
        let core = self.clone();
        self.run(async move {
            let homeserver = homeserver.trim();
            if homeserver.is_empty() {
                bail!(diddy_i18n::t!("Enter a homeserver."));
            }
            let client = core
                .look_up_homeserver(core.client_builder(), homeserver)
                .await?;
            let ids = ClientIds::load(&core.inner.paths.oauth_clients_file());
            Ok(oauth::discover(&client, &ids).await)
        })
    }

    /// Prepares a browser login and returns the URL to open, or `None` if it
    /// was cancelled in the meantime. A login that was started earlier and
    /// never finished is dropped.
    pub fn oauth_begin(
        &self,
        request: OAuthLoginRequest,
    ) -> CoreFuture<Option<OAuthAuthorization>> {
        // Numbered here rather than in the task: a Cancel pressed after this
        // call must win even if the task has not started yet.
        let attempt = self.next_oauth_attempt();
        let core = self.clone();
        self.run(async move {
            tokio::select! {
                biased;
                () = core.oauth_superseded(attempt) => Ok(None),
                authorization = core.oauth_begin_inner(attempt, request) => {
                    authorization.map(Some)
                }
            }
        })
    }

    /// Waits for the browser to deliver the result of the login started by
    /// [`Core::oauth_begin`] and signs in. Resolves to `false` if the login
    /// was cancelled with [`Core::oauth_cancel`].
    pub fn oauth_complete(&self) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move { core.oauth_complete_inner().await })
    }

    /// Abandons the login in progress, if any.
    pub fn oauth_cancel(&self) -> CoreFuture<()> {
        let attempt = self.next_oauth_attempt();
        let core = self.clone();
        self.run(async move {
            let mut pending = core.inner.oauth.lock().await;
            if pending
                .as_ref()
                .is_some_and(|pending| pending.attempt < attempt)
            {
                pending.take();
            }
            // The `m.login.sso` login shares the counter and this button.
            core.cancel_sso(attempt).await;
            Ok(())
        })
    }

    /// Where the user manages their account in the browser. `None` for
    /// sessions that do not use OAuth, where the homeserver has no such page.
    pub fn account_management_url(&self) -> CoreFuture<Option<String>> {
        let core = self.clone();
        self.run(async move {
            let client = {
                let active = core.inner.active.lock().await;
                let Some(active) = active.as_ref() else {
                    return Ok(None);
                };
                if !active.stored.session.is_oauth() {
                    return Ok(None);
                }
                active.client.clone()
            };
            let metadata = client
                .oauth()
                .cached_server_metadata()
                .await
                .map_err(crate::tasks::error)?;
            Ok(metadata
                .account_management_uri
                .as_ref()
                .and_then(oauth::web_url))
        })
    }

    pub(super) fn next_oauth_attempt(&self) -> u64 {
        let mut next = 0;
        self.inner.oauth_attempt.send_modify(|attempt| {
            *attempt += 1;
            next = *attempt;
        });
        next
    }

    /// Resolves once `attempt` was cancelled or replaced by a newer one.
    pub(super) async fn oauth_superseded(&self, attempt: u64) {
        let mut latest = self.inner.oauth_attempt.subscribe();
        // The sender lives as long as `self`, so this cannot fail.
        let _ = latest.wait_for(|latest| *latest != attempt).await;
    }

    async fn oauth_begin_inner(
        &self,
        attempt: u64,
        request: OAuthLoginRequest,
    ) -> Result<OAuthAuthorization> {
        if self.inner.active.lock().await.is_some() {
            bail!("already logged in");
        }
        let homeserver = request.homeserver.trim();
        if homeserver.is_empty() {
            bail!(diddy_i18n::t!("Enter a homeserver."));
        }
        // Replace an earlier attempt, and supersede a registration in progress.
        self.inner.oauth.lock().await.take();
        self.inner.registration.lock().await.take();

        let (client, store, passphrase) =
            LoginStore::open(self, &self.inner.paths.stores_dir(), homeserver).await?;

        let oauth = client.oauth();
        let clients_file = self.inner.paths.oauth_clients_file();
        let mut ids = ClientIds::load(&clients_file);
        // `build` below asks for the issuer and takes the id kept for it. It
        // prefers one kept for the homeserver's own address, though, which
        // would be wrong if the server has another issuer by now: only then
        // the issuer has to be known before.
        let issuer = if ids.get(client.homeserver().as_str()).is_some() {
            let metadata = oauth.server_metadata().await.map_err(discovery_error)?;
            Some(metadata.issuer)
        } else {
            None
        };
        let mut registration = ClientRegistrationData::new(oauth::client_metadata()?);
        // Reuse an earlier registration instead of registering Diddy again.
        registration.static_registrations = Some(ids.registrations(issuer.as_ref()));

        let listener = LoopbackListener::bind().await?;
        let mut login = oauth.login(listener.redirect_uri(), None, Some(registration), None);
        if request.create_account {
            login = login.prompt(vec![Prompt::Create]);
        }
        let authorization = login.build().await.map_err(|err| match err {
            OAuthError::Discovery(err) => discovery_error(err),
            err => crate::tasks::error(err).context(diddy_i18n::t!("Could not start signing in.")),
        })?;
        // What `build` was told, without asking again.
        let metadata = oauth.cached_server_metadata().await;
        let issuer = metadata.map_err(discovery_error)?.issuer.to_string();
        let reused_client_id = ids.get(&issuer).is_some();

        if let Some(client_id) = oauth.client_id()
            && ids.set(&issuer, client_id.as_str())
            && let Err(err) = ids.save(&clients_file)
        {
            warn!("failed to remember the OAuth client id: {err:#}");
        }

        let mut pending = self.inner.oauth.lock().await;
        if *self.inner.oauth_attempt.borrow() == attempt {
            *pending = Some(PendingOAuth {
                attempt,
                client,
                store,
                passphrase,
                listener,
                state: authorization.state,
                issuer,
                reused_client_id,
            });
        }
        Ok(OAuthAuthorization {
            url: authorization.url.to_string(),
        })
    }

    async fn oauth_complete_inner(&self) -> Result<bool> {
        let Some(pending) = self.inner.oauth.lock().await.take() else {
            return Ok(false);
        };
        let (attempt, issuer, state) = (pending.attempt, pending.issuer, pending.state);
        let (listener, passphrase) = (pending.listener, pending.passphrase);
        // Locals drop in reverse order, so the client releases the store
        // before the directory is removed.
        let store = pending.store;
        let client = pending.client;

        let redirect = tokio::select! {
            biased;
            () = self.oauth_superseded(attempt) => None,
            redirect = crate::tasks::time::timeout(LOGIN_TIMEOUT, listener.wait(state.secret())) => {
                Some(redirect)
            }
        };
        let query = match redirect {
            Some(Ok(Ok(Redirect::Authorized { query }))) => query,
            other => {
                client.oauth().abort_login(&state).await;
                // An issuer that no longer knows our client id shows its own
                // error page and never redirects, so all we see is the user
                // giving up. Register afresh next time.
                if pending.reused_client_id && matches!(other, None | Some(Err(_))) {
                    self.forget_client_id(&issuer);
                }
                return match other {
                    None => Ok(false),
                    Some(Err(_)) => bail!(diddy_i18n::t!("Signing in took too long. Try again.")),
                    Some(Ok(Err(err))) => Err(err),
                    Some(Ok(Ok(Redirect::Denied { error, description }))) => {
                        if error == "access_denied" {
                            bail!(diddy_i18n::t!("Signing in was declined in the browser."));
                        }
                        bail!("{}", refusal(&error, description.as_deref()));
                    }
                    Some(Ok(Ok(Redirect::Authorized { .. }))) => unreachable!("handled above"),
                };
            }
        };

        // A password sign-in supersedes registration, and the activation of
        // both is serialized through this lock.
        let mut registration = self.inner.registration.lock().await;
        registration.take();
        if self.inner.active.lock().await.is_some() {
            bail!("already logged in");
        }

        if let Err(err) = client.oauth().finish_login(UrlOrQuery::Query(query)).await {
            // The issuer may have dropped our registration; the next attempt
            // registers again instead of failing the same way.
            self.forget_client_id(&issuer);
            return Err(crate::tasks::error(err).context(diddy_i18n::t!("Signing in failed.")));
        }

        let full = client
            .oauth()
            .full_session()
            .context("no session after login")?;
        let stored = StoredSession {
            homeserver: client.homeserver().to_string(),
            store_dir: store.path().to_path_buf(),
            store_passphrase: passphrase,
            session: StoredAuth::OAuth {
                client_id: full.client_id.as_str().to_owned(),
                meta: full.user.meta,
                tokens: full.user.tokens,
            },
        };
        self.save_session(stored.clone()).await?;
        // The session owns the store from here on.
        let _ = store.keep();
        info!(?stored, "signed in with OAuth");
        self.activate(client, stored).await?;
        Ok(true)
    }

    fn forget_client_id(&self, issuer: &str) {
        let file = self.inner.paths.oauth_clients_file();
        let mut ids = ClientIds::load(&file);
        if ids.forget(issuer)
            && let Err(err) = ids.save(&file)
        {
            warn!("failed to forget the OAuth client id: {err:#}");
        }
    }
}

/// The store directory of a login in progress, removed when the login is
/// abandoned (dropped) unless [`LoginStore::keep`] handed it to the session.
///
/// Removal runs on a helper thread and retries for a while: tasks of the
/// dropped client can keep its SQLite files open a little longer, and Windows
/// cannot delete open files. It also works when the login future is dropped
/// mid-way, where nothing async can run.
pub(super) struct LoginStore {
    path: PathBuf,
    keep: bool,
}

impl LoginStore {
    pub(super) fn create(stores_dir: &Path) -> Result<Self> {
        let path = stores_dir.join(session::random_string(16));
        #[cfg(not(target_family = "wasm"))]
        std::fs::create_dir_all(&path)?;
        Ok(Self { path, keep: false })
    }

    /// Keep ownership of the temporary store until all SQLite opens have
    /// finished. Dropping the builder on Cancel can leave Tokio's blocking
    /// create_dir_all running after the directory was removed. Dropping the
    /// join handle instead lets the build finish and discard its own result.
    pub(super) async fn open(
        core: &Core,
        stores_dir: &Path,
        homeserver: &str,
    ) -> Result<(Client, Self, String)> {
        let store = Self::create(stores_dir)?;
        let homeserver = homeserver.to_owned();
        let core = core.clone();
        crate::tasks::spawn(async move {
            let passphrase = session::random_string(32);
            let builder = core.client_builder();
            #[cfg(not(target_family = "wasm"))]
            let builder = builder.sqlite_store_with_config_and_cache_path(
                super::store_config(store.path(), &passphrase),
                None::<PathBuf>,
            );
            #[cfg(target_family = "wasm")]
            let builder = core
                .browser_store(builder, store.path(), &passphrase)
                .await?;
            #[cfg(not(target_family = "wasm"))]
            let builder = core.with_sender_trust(builder);
            let builder = builder
                .handle_refresh_tokens()
                .with_encryption_settings(encryption::encryption_settings());
            let client = core.sign_in_client(builder, &homeserver).await?;
            Ok((client, store, passphrase))
        })
        .await
        .map_err(crate::tasks::error)?
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn keep(mut self) -> PathBuf {
        self.keep = true;
        std::mem::take(&mut self.path)
    }
}

impl Drop for LoginStore {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        let path = std::mem::take(&mut self.path);
        #[cfg(target_family = "wasm")]
        let _ = crate::browser_storage::remove_dir_all(path);
        #[cfg(not(target_family = "wasm"))]
        std::thread::spawn(move || {
            for _ in 0..100 {
                match std::fs::remove_dir_all(&path) {
                    Ok(()) => return,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
            warn!(
                "could not remove the store of an abandoned login: {}",
                path.display()
            );
        });
    }
}

/// What to tell the user when the server does not say who its issuer is.
fn discovery_error(err: OAuthDiscoveryError) -> anyhow::Error {
    if err.is_not_supported() {
        anyhow::anyhow!(diddy_i18n::t!(
            "This server does not support signing in with the browser."
        ))
    } else {
        crate::tasks::error(err).context(diddy_i18n::t!(
            "Could not read the server's sign-in settings."
        ))
    }
}

/// What to tell the user when the issuer sent the browser back with an error.
fn refusal(error: &str, description: Option<&str>) -> String {
    match description.filter(|description| !description.is_empty()) {
        Some(description) => diddy_i18n::t!(
            "The server refused to sign you in: {{reason}}",
            reason = description
        ),
        None => diddy_i18n::t!(
            "The server refused to sign you in ({{error}}).",
            error = error
        ),
    }
}

#[cfg(test)]
pub(super) mod tests;
