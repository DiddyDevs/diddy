//! Settings → Devices (#75): the account's devices, renaming them and signing
//! them out.
//!
//! Signing out other devices needs user-interactive auth: the first request
//! goes without auth and the server answers with its flows; if a password
//! flow is offered and the caller gave the account password, the request is
//! repeated with it. OAuth accounts sign devices out on the issuer's account
//! page instead, see [`Core::device_account_url`].

use anyhow::{Result, anyhow, bail};
use matrix_sdk::Client;
use matrix_sdk::ruma::OwnedDeviceId;
use matrix_sdk::ruma::api::client::uiaa::{
    AuthData, AuthType, MatrixUserIdentifier, Password, UiaaInfo, UserIdentifier,
};
use reqwest::Url;

use super::Core;
use crate::encryption::PasswordRequired;
use crate::planned::DeviceInfo;
use crate::service::CoreFuture;

/// What the account page of an OAuth issuer can be asked to show (MSC4191).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceAccountAction {
    /// The list of the account's devices ("Device Dashboard").
    List,
    /// Signing out one device.
    SignOut,
}

impl DeviceAccountAction {
    fn param(self) -> &'static str {
        match self {
            Self::List => "org.matrix.devices_list",
            Self::SignOut => "org.matrix.device_delete",
        }
    }
}

pub fn device_account_url(
    account_page: &str,
    action: DeviceAccountAction,
    device_id: Option<&str>,
) -> Option<String> {
    let mut url = Url::parse(account_page).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return None;
    }
    {
        let preserved = url
            .query_pairs()
            .into_owned()
            .filter(|(name, _)| !matches!(name.as_str(), "action" | "device_id"))
            .collect::<Vec<_>>();
        let mut query = url.query_pairs_mut();
        query.clear().extend_pairs(preserved);
        query.append_pair("action", action.param());
        if let (DeviceAccountAction::SignOut, Some(device_id)) = (action, device_id) {
            query.append_pair("device_id", device_id);
        }
    }
    Some(url.to_string())
}

/// The current device first, then the others with the most recently active
/// first; devices the server has no activity for come last.
pub(crate) fn sort_devices(devices: &mut [DeviceInfo]) {
    devices.sort_by(|a, b| {
        b.is_current
            .cmp(&a.is_current)
            .then_with(|| b.last_seen_ts.cmp(&a.last_seen_ts))
            .then_with(|| a.device_id.cmp(&b.device_id))
    });
}

/// Only the display name is human input. Matrix device IDs are opaque.
fn device_rename(id: String, name: &str) -> Result<(OwnedDeviceId, String)> {
    let name = name.trim();
    if name.is_empty() {
        bail!(diddy_i18n::t!("Enter a device name."));
    }
    Ok((id.into(), name.to_owned()))
}

/// The devices to sign out: without empty IDs or exact repeats. The current
/// device is signed out with Logout, not here.
pub(crate) fn devices_to_sign_out(ids: &[String], current: Option<&str>) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for id in ids.iter().filter(|id| !id.is_empty()) {
        if current == Some(id.as_str()) {
            bail!(diddy_i18n::t!(
                "This device cannot be signed out here. Use “Log Out” instead."
            ));
        }
        if !out.contains(id) {
            out.push(id.to_owned());
        }
    }
    if out.is_empty() {
        bail!(diddy_i18n::t!("Select the devices to log out."));
    }
    Ok(out)
}

/// Whether the server lets the request through with the account password
/// alone (a flow whose only stage is `m.login.password`).
fn password_flow_offered(info: &UiaaInfo) -> bool {
    info.flows
        .iter()
        .any(|flow| flow.stages.as_slice() == [AuthType::Password])
}

/// Check the offered flows before prompting for or forwarding a password.
pub(crate) fn challenge_password(info: &UiaaInfo, password: Option<String>) -> Result<String> {
    if !password_flow_offered(info) {
        bail!(diddy_i18n::t!(
            "Your server doesn't offer password-only confirmation. Try another Matrix client that supports your server's sign-in method."
        ));
    }
    password
        .filter(|p| !p.is_empty())
        .ok_or_else(|| PasswordRequired.into())
}

/// The message for a challenge Diddy cannot answer with a password.
const UNSUPPORTED_AUTH: &str =
    diddy_i18n::t_mark!("Your server asks for a confirmation step that Diddy cannot do.");

impl Core {
    /// The account's devices, the current one included (#75). The current
    /// device comes first, then the most recently active.
    pub fn devices(&self) -> CoreFuture<Vec<DeviceInfo>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let response = client.devices().await.map_err(crate::tasks::error)?;
            let current = client.device_id().map(ToOwned::to_owned);
            let user = client.user_id().map(ToOwned::to_owned);
            let encryption = client.encryption();
            let mut devices = Vec::with_capacity(response.devices.len());
            for device in response.devices {
                // Signed by the account's own cross-signing identity. A device
                // the crypto store does not know yet stays unknown.
                let verified = match &user {
                    Some(user) => match encryption.get_device(user, &device.device_id).await {
                        Ok(Some(known)) => Some(known.is_cross_signed_by_owner()),
                        Ok(None) | Err(_) => None,
                    },
                    None => None,
                };
                devices.push(DeviceInfo {
                    is_current: current.as_ref() == Some(&device.device_id),
                    device_id: device.device_id.to_string(),
                    display_name: device.display_name.filter(|name| !name.trim().is_empty()),
                    last_seen_ts: device.last_seen_ts.map(|ts| u64::from(ts.get())),
                    last_seen_ip: device.last_seen_ip,
                    verified,
                });
            }
            sort_devices(&mut devices);
            Ok(devices)
        })
    }

    /// Sets the display name of one of the account's devices (#75).
    pub fn rename_device(&self, device_id: String, name: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let (device_id, name) = device_rename(device_id, &name)?;
            let client = core.client().await?;
            client
                .rename_device(&device_id, &name)
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Signs the devices out. Needs the account password, or the issuer's
    /// account page for OAuth sessions (#75). Without a password, and if the
    /// server offers the password step, this fails with [`PasswordRequired`].
    pub fn delete_devices(
        &self,
        device_ids: Vec<String>,
        password: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let (client, oauth) = {
                let active = core.inner.active.lock().await;
                let active = active.as_ref().ok_or_else(|| anyhow!("not logged in"))?;
                (active.client.clone(), active.stored.session.is_oauth())
            };
            let current = client.device_id().map(|id| id.to_string());
            let ids: Vec<OwnedDeviceId> = devices_to_sign_out(&device_ids, current.as_deref())?
                .into_iter()
                .map(OwnedDeviceId::from)
                .collect();
            if oauth {
                bail!(diddy_i18n::t!(
                    "Your account is managed by an OAuth provider. Log devices out on its page."
                ));
            }
            let err = match client.delete_devices(&ids, None).await {
                Ok(_) => return Ok(()),
                Err(err) => err,
            };
            let Some(info) = err.as_uiaa_response() else {
                return Err(crate::tasks::error(err));
            };
            let password = challenge_password(info, password)?;
            let auth = password_auth(&client, info.session.clone(), password)?;
            match client.delete_devices(&ids, Some(auth)).await {
                Ok(_) => Ok(()),
                Err(err) => match err.as_uiaa_response() {
                    // A wrong password comes back as a fresh challenge.
                    Some(info) => match &info.auth_error {
                        Some(error) => Err(anyhow!(diddy_i18n::t!(
                            "The server did not accept the password: {{reason}}",
                            reason = error.message
                        ))),
                        None => Err(anyhow!(diddy_i18n::text(UNSUPPORTED_AUTH))),
                    },
                    None => Err(crate::tasks::error(err)),
                },
            }
        })
    }

    /// The issuer's account page for `action` on OAuth sessions, `None` for
    /// password sessions, which manage their devices here.
    pub fn device_account_url(
        &self,
        action: DeviceAccountAction,
        device_id: Option<String>,
    ) -> CoreFuture<Option<String>> {
        let page = self.account_management_url();
        Box::pin(async move {
            Ok(page
                .await?
                .and_then(|page| device_account_url(&page, action, device_id.as_deref())))
        })
    }
}

fn password_auth(client: &Client, session: Option<String>, password: String) -> Result<AuthData> {
    let user_id = client.user_id().ok_or_else(|| anyhow!("not logged in"))?;
    let identifier = UserIdentifier::Matrix(MatrixUserIdentifier::new(user_id.to_string()));
    let mut auth = Password::new(identifier, password);
    auth.session = session.filter(|session| !session.is_empty());
    Ok(AuthData::Password(auth))
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::api::client::uiaa::AuthFlow;

    use super::*;

    fn device(id: &str, current: bool, seen: Option<u64>) -> DeviceInfo {
        DeviceInfo {
            device_id: id.to_owned(),
            display_name: None,
            last_seen_ts: seen,
            last_seen_ip: None,
            verified: None,
            is_current: current,
        }
    }

    #[test]
    fn current_device_first_then_most_recent() {
        let mut devices = vec![
            device("OLD", false, Some(10)),
            device("NONE", false, None),
            device("ME", true, Some(5)),
            device("NEW", false, Some(30)),
        ];
        sort_devices(&mut devices);
        let order: Vec<_> = devices.iter().map(|d| d.device_id.as_str()).collect();
        assert_eq!(order, ["ME", "NEW", "OLD", "NONE"]);
    }

    #[test]
    fn rename_trims_only_the_display_name() {
        for id in ["ABC", " ABC", "ABC ", "  "] {
            let (target, name) = device_rename(id.into(), "  Laptop ").unwrap();
            assert_eq!(target.as_str(), id);
            assert_eq!(name, "Laptop");
        }
        assert!(device_rename("ABC".into(), "   ").is_err());
    }

    #[test]
    fn sign_out_drops_only_empty_ids_and_exact_repeats() {
        let ids = ["ABC", " ABC", "", "ABC ", " ABC", "  "].map(String::from);
        assert_eq!(
            devices_to_sign_out(&ids, Some("ME")).unwrap(),
            ["ABC", " ABC", "ABC ", "  "]
        );
        assert!(devices_to_sign_out(&["".into()], None).is_err());
    }

    #[test]
    fn sign_out_checks_the_exact_current_id() {
        let ids = [" ABC", "ABC "].map(String::from);
        assert_eq!(devices_to_sign_out(&ids, Some("ABC")).unwrap(), ids);
        assert!(devices_to_sign_out(&ids, Some(" ABC")).is_err());
        assert!(devices_to_sign_out(&ids, Some("ABC ")).is_err());
    }

    #[test]
    fn current_device_is_not_signed_out_here() {
        let ids = ["A".into(), "ME".into()];
        assert!(devices_to_sign_out(&ids, Some("ME")).is_err());
    }

    #[test]
    fn password_flow_needs_a_password_only_stage() {
        let info = |flows: Vec<Vec<AuthType>>| {
            UiaaInfo::new(flows.into_iter().map(AuthFlow::new).collect())
        };
        assert!(password_flow_offered(&info(vec![vec![AuthType::Password]])));
        assert!(password_flow_offered(&info(vec![
            vec![AuthType::Sso],
            vec![AuthType::Password],
        ])));
        assert!(!password_flow_offered(&info(vec![vec![AuthType::Sso]])));
        assert!(!password_flow_offered(&info(vec![vec![
            AuthType::Password,
            AuthType::EmailIdentity,
        ]])));
    }

    #[test]
    fn account_page_gets_the_action_and_device() {
        assert_eq!(
            device_account_url(
                "https://auth.example.org/account",
                DeviceAccountAction::SignOut,
                Some("ABC DEF"),
            )
            .as_deref(),
            Some(
                "https://auth.example.org/account?action=org.matrix.device_delete&device_id=ABC+DEF"
            )
        );
        assert_eq!(
            device_account_url(
                "https://auth.example.org/account?lang=de",
                DeviceAccountAction::List,
                None,
            )
            .as_deref(),
            Some("https://auth.example.org/account?lang=de&action=org.matrix.devices_list")
        );
        assert_eq!(
            device_account_url("file:///etc/passwd", DeviceAccountAction::List, None),
            None
        );
    }

    #[test]
    fn sign_out_replaces_all_issuer_actions_and_device_ids() {
        assert_eq!(
            device_account_url(
                "https://auth.example.org/account?action=list&device_id=old&lang=de\
                 &%61ction=other&device%5Fid=older&lang=en#devices",
                DeviceAccountAction::SignOut,
                Some("A&B=+#"),
            )
            .as_deref(),
            Some(
                "https://auth.example.org/account?lang=de&lang=en\
                 &action=org.matrix.device_delete&device_id=A%26B%3D%2B%23#devices"
            )
        );
    }

    #[test]
    fn dashboard_omits_issuer_and_caller_device_ids() {
        for device_id in [None, Some("ignored")] {
            assert_eq!(
                device_account_url(
                    "https://auth.example.org/account?device_id=old&action=delete&lang=de#top",
                    DeviceAccountAction::List,
                    device_id,
                )
                .as_deref(),
                Some("https://auth.example.org/account?lang=de&action=org.matrix.devices_list#top")
            );
        }
    }
}
