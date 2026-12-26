//! Password reset by email (issue #57): the commands. The rules and wording
//! are in [`crate::password_reset`].
//!
//! Two steps, because the user has to open the mailed link in between:
//! [`Core::request_password_reset`] has the homeserver send the mail and
//! remembers what the second step needs; [`Core::finish_password_reset`] sets
//! the new password once the link was opened. Nobody is signed in during
//! either, so the requests go out on a store-less client of their own.

use anyhow::{Context, bail};
use matrix_sdk::Client;
use matrix_sdk::HttpError;
use matrix_sdk::ruma::api::client::account::{
    change_password, request_password_change_token_via_email,
};
use matrix_sdk::ruma::api::error::ErrorBody;
use matrix_sdk::ruma::{OwnedClientSecret, OwnedSessionId, UInt};
use tracing::{debug, info};

use super::{Core, CoreFuture};
use crate::oauth;
use crate::password_reset::{self, FinishStep, PasswordResetStart};

/// A reset whose mail is out.
pub(super) struct PendingReset {
    /// As typed in the sign-in card; a new request for the same server and
    /// address re-sends the mail within this reset.
    homeserver: String,
    email: String,
    client: Client,
    client_secret: OwnedClientSecret,
    send_attempt: u32,
    sid: OwnedSessionId,
}

impl Core {
    /// Asks `homeserver` (as typed in the sign-in card) to mail a reset link
    /// to `email` (#57). Asking again for the same server and address sends
    /// the mail again. Servers using OAuth 2.0 (MSC3861) do not reset
    /// passwords for clients; for them the result names their account page.
    pub fn request_password_reset(
        &self,
        homeserver: String,
        email: String,
    ) -> CoreFuture<PasswordResetStart> {
        let core = self.clone();
        self.run(async move {
            let homeserver = homeserver.trim().to_owned();
            if homeserver.is_empty() {
                bail!(diddy_i18n::t!("Enter a homeserver."));
            }
            let email =
                password_reset::normalize_reset_email(&email).map_err(anyhow::Error::msg)?;
            if core.inner.active.lock().await.is_some() {
                bail!(diddy_i18n::t!("You are already signed in."));
            }

            let mut pending = core.inner.password_reset.lock().await;
            // A re-send keeps the reset (and the first mail's link) even if
            // it fails; the attempt counter moves on regardless, or the
            // server would take the next try for a retry and send nothing.
            let resend = pending
                .as_mut()
                .filter(|reset| reset.homeserver == homeserver && reset.email == email)
                .map(|reset| {
                    reset.send_attempt += 1;
                    (
                        reset.client.clone(),
                        reset.client_secret.clone(),
                        reset.send_attempt,
                    )
                });
            if resend.is_none() {
                pending.take();
            }
            let (client, client_secret, send_attempt) = match resend {
                Some(resend) => resend,
                None => {
                    let client = core
                        .client_builder()
                        .server_name_or_homeserver_url(&homeserver)
                        .build()
                        .await
                        .map_err(crate::tasks::error)
                        .context(diddy_i18n::t!("Homeserver not found."))?;
                    if let Some(start) = account_page(&client).await {
                        return Ok(start);
                    }
                    (client, password_reset::new_client_secret()?, 1)
                }
            };

            let request = request_password_change_token_via_email::v3::Request::new(
                client_secret.clone(),
                email.clone(),
                UInt::from(send_attempt),
            );
            let response = client.send(request).await.map_err(|err| {
                let (kind, status, message) = describe(&err);
                debug!("requesting the reset mail failed: {err}");
                anyhow::Error::msg(password_reset::request_token_error(kind, status, message))
            })?;
            info!("password reset mail requested (attempt {send_attempt})");
            *pending = Some(PendingReset {
                homeserver,
                email: email.clone(),
                client,
                client_secret,
                send_attempt,
                sid: response.sid,
            });
            Ok(PasswordResetStart::EmailSent { email })
        })
    }

    /// Sets the new password of the reset started by
    /// [`Core::request_password_reset`], once the user opened the mailed
    /// link. `logout_devices` signs out every other session of the account.
    /// If the link was not opened yet the error says so and the reset stays
    /// pending, so the user can open it and try again.
    pub fn finish_password_reset(
        &self,
        new_password: String,
        logout_devices: bool,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            if new_password.is_empty() {
                bail!(diddy_i18n::t!("Enter a new password."));
            }
            let mut pending = core.inner.password_reset.lock().await;
            let reset = pending.as_ref().context(diddy_i18n::t!(
                "Request the email again: the reset was cancelled."
            ))?;

            let mut session = None;
            loop {
                let in_session = session.is_some();
                let mut request = change_password::v3::Request::new(new_password.clone());
                request.logout_devices = logout_devices;
                request.auth = Some(password_reset::email_identity_auth(
                    &reset.sid,
                    &reset.client_secret,
                    session.take(),
                )?);
                let err = match reset.client.send(request).await {
                    Ok(_) => break,
                    Err(err) => err,
                };
                if let Some(info) = err.as_uiaa_response() {
                    match password_reset::finish_step(info, in_session) {
                        FinishStep::RetryInSession(id) => {
                            session = Some(id);
                            continue;
                        }
                        FinishStep::Fail(message) => bail!("{message}"),
                    }
                }
                let (kind, status, message) = describe(&err);
                debug!("setting the new password failed: {err}");
                bail!("{}", password_reset::finish_error(kind, status, message));
            }
            info!("password reset");
            pending.take();
            Ok(())
        })
    }

    /// Forgets the reset in progress, if any. The mailed link then leads
    /// nowhere.
    pub fn cancel_password_reset(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.inner.password_reset.lock().await.take();
            Ok(())
        })
    }
}

/// Servers with OAuth 2.0 metadata leave the account, password included, to
/// their issuer; their `/account/password` endpoints are switched off.
async fn account_page(client: &Client) -> Option<PasswordResetStart> {
    let metadata = client.oauth().server_metadata().await.ok()?;
    Some(PasswordResetStart::AccountPage {
        url: metadata
            .account_management_uri
            .as_ref()
            .and_then(oauth::web_url),
    })
}

/// The error code, HTTP status and server message of a failed request.
fn describe(
    err: &HttpError,
) -> (
    Option<&matrix_sdk::ruma::api::error::ErrorKind>,
    Option<u16>,
    Option<&str>,
) {
    let Some(error) = err.as_client_api_error() else {
        return (None, None, None);
    };
    let message = match &error.body {
        ErrorBody::Standard(body) => Some(body.message.as_str()),
        _ => None,
    };
    (
        error.error_kind(),
        Some(error.status_code.as_u16()),
        message,
    )
}
