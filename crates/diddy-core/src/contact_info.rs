//! Contact information (#77): the account's email addresses and phone
//! numbers (`/account/3pid`), shown in Settings > Account, and email
//! notifications, which are a pusher of kind `email` for one of those
//! addresses (Settings > Notifications).

use anyhow::{Context, Result, anyhow};
use matrix_sdk::Client;
use matrix_sdk::ruma::api::client::account::get_3pids;
use matrix_sdk::ruma::api::client::push::{
    EmailPusherData, Pusher, PusherIds, PusherInit, PusherKind, get_pushers, set_pusher,
};

use crate::service::{Core, CoreFuture};

pub const EMAIL_APP_ID: &str = "m.email";

/// An email address or phone number of the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThirdPartyId {
    /// `email` or `msisdn`.
    pub medium: String,
    pub address: String,
}

/// Email addresses first, then phone numbers, then anything else; each group
/// sorted by address so the list does not jump around. Repeats are dropped.
pub fn sorted_ids(mut ids: Vec<ThirdPartyId>) -> Vec<ThirdPartyId> {
    fn rank(medium: &str) -> u8 {
        match medium {
            "email" => 0,
            "msisdn" => 1,
            _ => 2,
        }
    }
    ids.sort_by(|a, b| {
        rank(&a.medium)
            .cmp(&rank(&b.medium))
            .then_with(|| a.medium.cmp(&b.medium))
            .then_with(|| a.address.cmp(&b.address))
    });
    ids.dedup();
    ids
}

/// The email addresses among `ids`, in their order.
pub fn email_addresses(ids: &[ThirdPartyId]) -> Vec<String> {
    ids.iter()
        .filter(|id| id.medium == "email")
        .map(|id| id.address.clone())
        .collect()
}

/// The email pushers that belong to one of the account's addresses.
/// Addresses compare without regard to case, as servers store them in
/// lower case.
pub fn matching_email_pushers(emails: &[String], email_pushers: &[PusherIds]) -> Vec<PusherIds> {
    email_pushers
        .iter()
        .filter(|ids| {
            emails
                .iter()
                .any(|email| email.eq_ignore_ascii_case(&ids.pushkey))
        })
        .cloned()
        .collect()
}

/// Whether email notifications are on: `None` without an email address,
/// otherwise whether one of the addresses has an email pusher.
pub fn email_notification_state(emails: &[String], email_pushers: &[PusherIds]) -> Option<bool> {
    if emails.is_empty() {
        return None;
    }
    Some(!matching_email_pushers(emails, email_pushers).is_empty())
}

/// The pusher that turns email notifications on for `address`.
pub fn email_pusher(address: &str) -> Pusher {
    let mut data = EmailPusherData::new();
    // Synapse names the app in its emails after `brand`.
    data.data.insert("brand".to_owned(), "Diddy".into());
    PusherInit {
        ids: PusherIds::new(address.to_owned(), EMAIL_APP_ID.to_owned()),
        kind: PusherKind::Email(data),
        app_display_name: "Email Notifications".to_owned(),
        device_display_name: address.to_owned(),
        profile_tag: None,
        lang: "en".to_owned(),
    }
    .into()
}

impl Core {
    /// The account's email addresses and phone numbers (#77).
    pub fn third_party_ids(&self) -> CoreFuture<Vec<ThirdPartyId>> {
        let core = self.clone();
        self.run(async move { fetch_ids(&core.client().await?).await })
    }

    /// Whether email notifications are on; `None` without an email address (#77).
    pub fn email_notifications(&self) -> CoreFuture<Option<bool>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let emails = email_addresses(&fetch_ids(&client).await?);
            if emails.is_empty() {
                return Ok(None);
            }
            let pushers = fetch_email_pushers(&client).await?;
            Ok(email_notification_state(&emails, &pushers))
        })
    }

    /// Turns email notifications on for the first address, or off for all.
    pub fn set_email_notifications(&self, enabled: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let emails = email_addresses(&fetch_ids(&client).await?);
            let first = emails.first().ok_or_else(|| {
                anyhow!(diddy_i18n::t!(
                    "Your account does not have any email attached."
                ))
            })?;
            let existing = matching_email_pushers(&emails, &fetch_email_pushers(&client).await?);
            if enabled {
                if existing.is_empty() {
                    client
                        .send(set_pusher::v3::Request::post(email_pusher(first)))
                        .await
                        .map_err(crate::tasks::error)
                        .context(diddy_i18n::t!("Could not turn on email notifications."))?;
                }
            } else {
                for ids in existing {
                    client
                        .send(set_pusher::v3::Request::delete(ids))
                        .await
                        .map_err(crate::tasks::error)
                        .context(diddy_i18n::t!("Could not turn off email notifications."))?;
                }
            }
            Ok(())
        })
    }
}

async fn fetch_ids(client: &Client) -> Result<Vec<ThirdPartyId>> {
    let response = client
        .send(get_3pids::v3::Request::new())
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not load the contact information."))?;
    Ok(sorted_ids(
        response
            .threepids
            .into_iter()
            .map(|id| ThirdPartyId {
                medium: id.medium.as_str().to_owned(),
                address: id.address,
            })
            .collect(),
    ))
}

/// The IDs of the account's pushers of kind `email`.
async fn fetch_email_pushers(client: &Client) -> Result<Vec<PusherIds>> {
    let response = client
        .send(get_pushers::v3::Request::new())
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!(
            "Could not load the email notification setting."
        ))?;
    Ok(response
        .pushers
        .into_iter()
        .filter(|pusher| matches!(pusher.kind, PusherKind::Email(_)))
        .map(|pusher| pusher.ids)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(medium: &str, address: &str) -> ThirdPartyId {
        ThirdPartyId {
            medium: medium.to_owned(),
            address: address.to_owned(),
        }
    }

    fn pusher(pushkey: &str) -> PusherIds {
        PusherIds::new(pushkey.to_owned(), EMAIL_APP_ID.to_owned())
    }

    #[test]
    fn emails_come_first_and_sorted() {
        let ids = sorted_ids(vec![
            id("msisdn", "491701234567"),
            id("email", "zoe@example.org"),
            id("email", "alice@example.org"),
            id("email", "alice@example.org"),
        ]);
        assert_eq!(
            ids,
            [
                id("email", "alice@example.org"),
                id("email", "zoe@example.org"),
                id("msisdn", "491701234567"),
            ]
        );
        assert_eq!(
            email_addresses(&ids),
            ["alice@example.org", "zoe@example.org"]
        );
    }

    #[test]
    fn no_email_means_no_setting() {
        assert_eq!(
            email_notification_state(&[], &[pusher("a@example.org")]),
            None
        );
    }

    #[test]
    fn a_pusher_for_one_of_the_addresses_turns_it_on() {
        let emails = vec!["Alice@example.org".to_owned(), "b@example.org".to_owned()];
        assert_eq!(email_notification_state(&emails, &[]), Some(false));
        assert_eq!(
            email_notification_state(&emails, &[pusher("other@example.org")]),
            Some(false)
        );
        assert_eq!(
            email_notification_state(&emails, &[pusher("alice@example.org")]),
            Some(true)
        );
        assert_eq!(
            matching_email_pushers(
                &emails,
                &[pusher("b@example.org"), pusher("other@example.org")]
            ),
            [pusher("b@example.org")]
        );
    }

    #[test]
    fn the_pusher_is_an_email_pusher_for_the_address() {
        let pusher = email_pusher("alice@example.org");
        assert_eq!(pusher.ids.pushkey, "alice@example.org");
        assert_eq!(pusher.ids.app_id, EMAIL_APP_ID);
        assert_eq!(pusher.device_display_name, "alice@example.org");
        let PusherKind::Email(data) = pusher.kind else {
            panic!("not an email pusher");
        };
        assert_eq!(data.data["brand"], "Diddy");
    }
}

#[cfg(target_family = "wasm")]
impl Core {
    /// Only event IDs go to the gateway. The browser subscription is scoped
    /// to this device and can be revoked independently of email pushers.
    pub fn browser_push(&self, key: String, url: String, subscription: String) -> CoreFuture<()> {
        use matrix_sdk::ruma::push::{HttpPusherData, PushFormat};
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let ids = PusherIds::new(key, "zip.diddy.web".into());
            let request = if subscription.is_empty() {
                set_pusher::v3::Request::delete(ids)
            } else {
                let gateway = reqwest::Url::parse(&url)?;
                anyhow::ensure!(
                    gateway.scheme() == "https" && gateway.path() == "/_matrix/push/v1/notify",
                    "Invalid push gateway"
                );
                let mut data = HttpPusherData::new(url);
                data.format = Some(PushFormat::EventIdOnly);
                data.data
                    .insert("subscription".into(), serde_json::from_str(&subscription)?);
                set_pusher::v3::Request::post(
                    PusherInit {
                        ids,
                        kind: PusherKind::Http(data),
                        app_display_name: "Diddy".into(),
                        device_display_name: "Web browser".into(),
                        profile_tag: None,
                        lang: "en".into(),
                    }
                    .into(),
                )
            };
            client.send(request).await.map_err(crate::tasks::error)?;
            Ok(())
        })
    }
}
