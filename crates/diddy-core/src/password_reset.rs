//! Password reset by email ("Forget Password?", issue #57): the rules that
//! need no homeserver. The commands live in `service/password_reset.rs`.
//!
//! The previous client (Lndr2501/diddy, `pages/auth/reset-password/`) asks
//! for the account's email address and the new password, has the homeserver
//! mail a link (`POST /account/password/email/requestToken`), and once the
//! user has opened it sets the password with `POST /account/password`,
//! authenticated by the `m.login.email.identity` stage. Servers that hand
//! their accounts to an OAuth 2.0 issuer (MSC3861, next-gen auth) do not offer
//! this; their account page does it instead.

use matrix_sdk::ruma::api::client::uiaa::{AuthData, AuthType, UiaaInfo};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::{ClientSecret, OwnedClientSecret, OwnedSessionId};
use serde_json::json;

use crate::session;

/// What the first step of a password reset did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasswordResetStart {
    /// The homeserver mailed a link to `email`; once it is opened,
    /// [`Core::finish_password_reset`](crate::Core::finish_password_reset)
    /// sets the new password.
    EmailSent { email: String },
    /// The server's accounts are managed by its OAuth 2.0 issuer, which does
    /// not take resets from clients. `url` is the issuer's account page, if it
    /// names one.
    AccountPage { url: Option<String> },
}

/// Shown when the server does not reset passwords by email at all.
pub const UNSUPPORTED: &str =
    "This server does not reset passwords by email. Ask its administrator for help.";
/// Shown when the new password is submitted before the link was opened.
pub const LINK_NOT_OPENED: &str =
    "The link in the email has not been opened yet. Open it, then try again.";
const RATE_LIMITED: &str = "Too many attempts. Wait a moment and try again.";

/// Trims the address and checks that it looks like one. The homeserver has
/// the final word; this only catches a username typed by mistake.
pub fn normalize_reset_email(input: &str) -> Result<String, &'static str> {
    let email = input.trim();
    if email.is_empty() {
        return Err("Enter the email address of your account.");
    }
    match email.split_once('@') {
        Some((local, domain))
            if !local.is_empty()
                && !domain.is_empty()
                && !domain.contains('@')
                && !email.chars().any(char::is_whitespace) =>
        {
            Ok(email.to_owned())
        }
        _ => Err("Enter a valid email address."),
    }
}

/// The new password and its confirmation, as the previous client's
/// `ConfirmPasswordMatch` checks them.
pub fn check_new_password(password: &str, confirmation: &str) -> Result<(), &'static str> {
    if password.is_empty() {
        return Err("Enter a new password.");
    }
    if password != confirmation {
        return Err("The passwords do not match.");
    }
    Ok(())
}

/// A fresh `client_secret` for one reset: it ties the mailed link to this
/// client. Alphanumeric, so it fits the spec's `[0-9a-zA-Z.=_-]` alphabet.
pub(crate) fn new_client_secret() -> anyhow::Result<OwnedClientSecret> {
    Ok(ClientSecret::parse(session::random_string(32))?)
}

/// The `m.login.email.identity` stage proving that the link was opened.
pub(crate) fn email_identity_auth(
    sid: &OwnedSessionId,
    client_secret: &OwnedClientSecret,
    session: Option<String>,
) -> serde_json::Result<AuthData> {
    let mut data = serde_json::Map::new();
    data.insert(
        "threepid_creds".to_owned(),
        json!({ "sid": sid, "client_secret": client_secret }),
    );
    AuthData::new(AuthType::EmailIdentity.as_str(), session, data)
}

/// The wording for a failed `requestToken`. `message` is the server's own
/// text, used where we have nothing more specific to say.
pub(crate) fn request_token_error(
    kind: Option<&ErrorKind>,
    status: Option<u16>,
    message: Option<&str>,
) -> String {
    match kind {
        Some(ErrorKind::ThreepidNotFound) => {
            "No account on this server uses that email address.".to_owned()
        }
        Some(ErrorKind::InvalidParam | ErrorKind::BadJson) => {
            "Enter a valid email address.".to_owned()
        }
        Some(ErrorKind::LimitExceeded(_)) => RATE_LIMITED.to_owned(),
        Some(
            ErrorKind::ThreepidDenied
            | ErrorKind::ThreepidMediumNotSupported
            | ErrorKind::ServerNotTrusted
            | ErrorKind::Unrecognized,
        ) => UNSUPPORTED.to_owned(),
        _ if matches!(status, Some(404 | 405 | 501)) => UNSUPPORTED.to_owned(),
        _ => server_message(message, "Could not send the email. Try again."),
    }
}

/// What to do after `POST /account/password` answered with a 401.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FinishStep {
    /// Send the same proof again within the session the server opened.
    RetryInSession(String),
    /// Tell the user.
    Fail(String),
}

/// Reads the 401 of `POST /account/password`. `in_session` is whether the
/// request already carried a UIA session: servers may want the stage repeated
/// inside the session they open on the first request.
pub(crate) fn finish_step(info: &UiaaInfo, in_session: bool) -> FinishStep {
    if let Some(error) = &info.auth_error {
        return FinishStep::Fail(finish_error(Some(&error.kind), None, Some(&error.message)));
    }
    let email_flow = info.flows.iter().any(|flow| {
        flow.stages
            .iter()
            .all(|stage| *stage == AuthType::EmailIdentity)
            && !flow.stages.is_empty()
    });
    if !email_flow {
        return FinishStep::Fail(UNSUPPORTED.to_owned());
    }
    match &info.session {
        Some(session) if !in_session => FinishStep::RetryInSession(session.clone()),
        // The stage was sent and not accepted, without a reason: the address
        // is not validated yet.
        _ => FinishStep::Fail(LINK_NOT_OPENED.to_owned()),
    }
}

/// The wording for a failed `POST /account/password`.
pub(crate) fn finish_error(
    kind: Option<&ErrorKind>,
    status: Option<u16>,
    message: Option<&str>,
) -> String {
    match kind {
        // Synapse: "Unable to get validated threepid" until the link is opened.
        Some(ErrorKind::Unauthorized | ErrorKind::ThreepidAuthFailed) => LINK_NOT_OPENED.to_owned(),
        Some(ErrorKind::WeakPassword) => match message.map(str::trim) {
            Some(message) if !message.is_empty() => {
                format!("Choose a stronger password: {message}")
            }
            _ => "Choose a stronger password.".to_owned(),
        },
        Some(ErrorKind::LimitExceeded(_)) => RATE_LIMITED.to_owned(),
        Some(ErrorKind::Unrecognized) => UNSUPPORTED.to_owned(),
        _ if matches!(status, Some(404 | 405 | 501)) => UNSUPPORTED.to_owned(),
        _ => server_message(message, "Could not reset the password. Try again."),
    }
}

fn server_message(message: Option<&str>, fallback: &str) -> String {
    match message.map(str::trim) {
        Some(message) if !message.is_empty() => message.to_owned(),
        _ => fallback.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::api::client::uiaa::AuthFlow;
    use matrix_sdk::ruma::api::error::{LimitExceededErrorData, StandardErrorBody};

    use super::*;

    #[test]
    fn email_is_trimmed_and_must_look_like_one() {
        assert_eq!(
            normalize_reset_email("  alice@example.org "),
            Ok("alice@example.org".to_owned())
        );
        assert_eq!(
            normalize_reset_email("  "),
            Err("Enter the email address of your account.")
        );
        for wrong in [
            "alice",
            "@example.org",
            "alice@",
            "a@b@c",
            "al ice@example.org",
        ] {
            assert_eq!(
                normalize_reset_email(wrong),
                Err("Enter a valid email address."),
                "{wrong}"
            );
        }
    }

    #[test]
    fn new_password_must_be_given_twice() {
        assert_eq!(check_new_password("", ""), Err("Enter a new password."));
        assert_eq!(
            check_new_password("secret", "secrte"),
            Err("The passwords do not match.")
        );
        assert_eq!(check_new_password("secret", "secret"), Ok(()));
    }

    #[test]
    fn client_secrets_are_fresh_and_valid() {
        let a = new_client_secret().unwrap();
        let b = new_client_secret().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.as_str().len(), 32);
    }

    #[test]
    fn email_stage_carries_the_threepid_credentials() {
        let sid: OwnedSessionId = "sid123".try_into().unwrap();
        let secret = ClientSecret::parse("secret").unwrap();
        let auth = email_identity_auth(&sid, &secret, Some("uia".to_owned())).unwrap();
        assert_eq!(
            serde_json::to_value(&auth).unwrap(),
            json!({
                "type": "m.login.email.identity",
                "threepid_creds": { "sid": "sid123", "client_secret": "secret" },
                "session": "uia",
            })
        );
        let auth = email_identity_auth(&sid, &secret, None).unwrap();
        // ruma writes the absent session as `null`, which servers read as
        // "no session yet".
        assert_eq!(
            serde_json::to_value(&auth).unwrap().get("session"),
            Some(&serde_json::Value::Null)
        );
    }

    #[test]
    fn request_token_errors_are_worded_for_people() {
        assert_eq!(
            request_token_error(Some(&ErrorKind::ThreepidNotFound), Some(400), Some("x")),
            "No account on this server uses that email address."
        );
        assert_eq!(
            request_token_error(Some(&ErrorKind::Unrecognized), Some(404), None),
            UNSUPPORTED
        );
        assert_eq!(request_token_error(None, Some(404), None), UNSUPPORTED);
        assert_eq!(
            request_token_error(
                Some(&ErrorKind::LimitExceeded(LimitExceededErrorData::new())),
                Some(429),
                None
            ),
            RATE_LIMITED
        );
        // Synapse without e-mail settings says so itself.
        assert_eq!(
            request_token_error(
                Some(&ErrorKind::Unknown),
                Some(400),
                Some("Email-based password resets have been disabled on this server")
            ),
            "Email-based password resets have been disabled on this server"
        );
        assert_eq!(
            request_token_error(None, None, None),
            "Could not send the email. Try again."
        );
    }

    #[test]
    fn finish_errors_are_worded_for_people() {
        assert_eq!(
            finish_error(
                Some(&ErrorKind::Unauthorized),
                Some(401),
                Some("Unable to get validated threepid")
            ),
            LINK_NOT_OPENED
        );
        assert_eq!(
            finish_error(
                Some(&ErrorKind::WeakPassword),
                Some(400),
                Some("Password too short")
            ),
            "Choose a stronger password: Password too short"
        );
        assert_eq!(
            finish_error(Some(&ErrorKind::WeakPassword), Some(400), Some(" ")),
            "Choose a stronger password."
        );
        assert_eq!(
            finish_error(Some(&ErrorKind::Forbidden), Some(403), Some("Nope")),
            "Nope"
        );
        assert_eq!(
            finish_error(None, Some(500), None),
            "Could not reset the password. Try again."
        );
    }

    fn uiaa(flows: &[&[AuthType]], session: Option<&str>) -> UiaaInfo {
        let mut info = UiaaInfo::new(
            flows
                .iter()
                .map(|stages| AuthFlow::new(stages.to_vec()))
                .collect(),
        );
        info.session = session.map(str::to_owned);
        info
    }

    #[test]
    fn first_401_without_error_is_retried_in_its_session() {
        let info = uiaa(&[&[AuthType::EmailIdentity]], Some("s1"));
        assert_eq!(
            finish_step(&info, false),
            FinishStep::RetryInSession("s1".to_owned())
        );
        // Inside the session the stage still is not accepted: not validated.
        assert_eq!(
            finish_step(&info, true),
            FinishStep::Fail(LINK_NOT_OPENED.to_owned())
        );
    }

    #[test]
    fn unvalidated_address_says_to_open_the_link() {
        let mut info = uiaa(&[&[AuthType::EmailIdentity]], Some("s1"));
        info.auth_error = Some(Box::new(StandardErrorBody::new(
            ErrorKind::Unauthorized,
            "Unable to get validated threepid".to_owned(),
        )));
        assert_eq!(
            finish_step(&info, false),
            FinishStep::Fail(LINK_NOT_OPENED.to_owned())
        );
    }

    #[test]
    fn servers_without_an_email_flow_are_unsupported() {
        let info = uiaa(&[&[AuthType::Password]], Some("s1"));
        assert_eq!(
            finish_step(&info, false),
            FinishStep::Fail(UNSUPPORTED.to_owned())
        );
        let info = uiaa(&[&[AuthType::EmailIdentity, AuthType::Terms]], Some("s1"));
        assert_eq!(
            finish_step(&info, false),
            FinishStep::Fail(UNSUPPORTED.to_owned())
        );
    }
}
