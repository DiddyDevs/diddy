//! Keeps the public fields of the own profile as the account data says; the
//! rules are in [`crate::profile::sharing`].

use anyhow::{Context as _, Result};
use matrix_sdk::Client;
use matrix_sdk::ruma::events::AnyGlobalAccountDataEvent;
use matrix_sdk::ruma::profile::{ProfileFieldName, ProfileFieldValue};
use matrix_sdk::ruma::serde::Raw;
use serde_json::Value;
use tracing::{debug, warn};

use super::{Core, CoreFuture, own_profile_wait};
use crate::account_lists::fetch;
use crate::direct::DIRECT_EVENT;
use crate::events::CoreEvent;
use crate::ignored_users::IGNORED_USERS_TYPE;
use crate::profile::sharing::{
    Audience, ProfileSharing, Published, Publisher, SHARING_EVENT, Shared,
};
use crate::profile::{BADGES_FIELD, OWN_PROFILE_EVENT, PROFILE_FIELD};

/// How long until the public fields and the contacts are looked at again.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The own account data that the public fields were made from last.
#[derive(Clone)]
pub(super) struct Source {
    my_profile: Value,
    pub(super) sharing: Value,
}

/// Whether the homeserver lets us write our fields.
pub(super) async fn supported(client: &Client) -> Result<bool> {
    let capabilities = client.homeserver_capabilities();
    let fields = capabilities.extended_profile_fields().await;
    let fields = fields.map_err(crate::tasks::error)?;
    Ok([PROFILE_FIELD, BADGES_FIELD]
        .into_iter()
        .all(|field| fields.can_set_field(&ProfileFieldName::from(field))))
}

impl Core {
    /// Brings the public fields in line with the account data. The caller
    /// holds `profiles.writing`. If this fails it is tried again later.
    pub(super) async fn publish_own_profile(&self, client: &Client) -> Result<Shared> {
        let result = self.try_to_publish(client).await;
        if result.is_err() {
            self.inner.profiles.publish.notify_one();
        }
        result
    }

    async fn try_to_publish(&self, client: &Client) -> Result<Shared> {
        let own = client.user_id().context("not logged in")?;
        let supported = supported(client).await?;
        let mut publisher = match supported {
            true => Some(Publisher::new(there(client, own).await?)),
            false => None,
        };
        loop {
            // An error here ends it: nothing is public that we are not sure of.
            let sharing = fetch(client, SHARING_EVENT).await?;
            let source = Source {
                sharing: self.with_circle(client, sharing).await?,
                my_profile: fetch(client, OWN_PROFILE_EVENT).await?,
            };
            let wanted = Published::wanted(own.as_str(), &source.my_profile, &source.sharing);
            let changes = match &mut publisher {
                Some(publisher) => publisher.next(wanted),
                None => Vec::new(),
            };
            if changes.is_empty() {
                let audience = Audience::of(&source.sharing);
                if let Ok(mut known) = self.inner.profiles.source.lock() {
                    *known = Some(source);
                }
                if let Ok(mut sharing) = self.inner.profiles.sharing.lock() {
                    *sharing = Some(ProfileSharing {
                        audience,
                        supported,
                    });
                }
                self.emit(CoreEvent::ProfileSharingChanged);
                return Ok(Shared::new(audience, supported));
            }
            for (field, value) in changes {
                let account = client.account();
                match value {
                    Some(value) => {
                        let value = ProfileFieldValue::new(field, value)?;
                        account.set_profile_field(value).await
                    }
                    None => account.delete_profile_field(field.into()).await,
                }
                .map_err(crate::tasks::error)?;
            }
        }
    }

    /// Publishes on signing in, for what was left undone or changed without
    /// this device, and whenever somebody asks for it afterwards.
    pub(in crate::service) async fn keep_own_profile_published(self, client: Client) {
        loop {
            for tries in 0.. {
                crate::tasks::time::sleep(own_profile_wait(tries)).await;
                let _writing = self.inner.profiles.writing.lock().await;
                match self.try_to_publish(&client).await {
                    Ok(_) => break,
                    Err(err) => warn!("publishing the own profile failed: {err:#}"),
                }
            }
            // Who is a contact also changes without a word to us.
            let asked = self.inner.profiles.publish.notified();
            crate::tasks::time::timeout(LOOK_AGAIN, asked).await.ok();
        }
    }

    /// Another device saved the profile or chose who sees it.
    pub(in crate::service) fn watch_own_profile(&self, client: &Client) {
        // Weak: the client stores its handlers (see `WeakCore`).
        let core = self.downgrade();
        client.add_event_handler(
            move |event: Raw<AnyGlobalAccountDataEvent>, client: Client| {
                let core = core.clone();
                async move {
                    let (Some(core), Ok(Some(kind)), Ok(Some(content))) = (
                        core.upgrade(),
                        event.get_field::<String>("type"),
                        event.get_field::<Value>("content"),
                    ) else {
                        return;
                    };
                    if [DIRECT_EVENT, IGNORED_USERS_TYPE].contains(&kind.as_str())
                        && core
                            .profile_sharing()
                            .is_some_and(|sharing| sharing.audience == Audience::Contacts)
                    {
                        core.inner.profiles.publish.notify_one();
                    }
                    if ![OWN_PROFILE_EVENT, SHARING_EVENT].contains(&kind.as_str())
                        || core.inner.profiles.is_published(&kind, &content)
                    {
                        return;
                    }
                    core.inner.profiles.publish.notify_one();
                    let Some(own) = client.user_id().map(ToString::to_string) else {
                        return;
                    };
                    // Not in the handler: sync would wait for the server.
                    let loader = core.clone();
                    core.spawn(async move {
                        if let Err(err) = loader.request_profile(own, true).await {
                            debug!("reading the changed profile failed: {err:#}");
                        }
                    });
                }
            },
        );
    }

    /// Who can see the own Diddy profile; `None` until the server has said.
    /// Changes come as [`CoreEvent::ProfileSharingChanged`].
    pub fn profile_sharing(&self) -> Option<ProfileSharing> {
        *self.inner.profiles.sharing.lock().ok()?
    }

    /// Chooses who can see the Diddy profile, for all devices of the account.
    pub fn set_profile_audience(&self, audience: Audience) -> CoreFuture<Shared> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let _writing = core.inner.profiles.writing.lock().await;
            core.change_account_list(&client, SHARING_EVENT, move |sharing| {
                Ok(audience.put_into(sharing))
            })
            .await?;
            core.publish_own_profile(&client)
                .await
                .context(diddy_i18n::t!(
                    "Saved to your account, but the public profile has not changed yet. Diddy keeps trying."
                ))
        })
    }
}

impl super::Profiles {
    fn is_published(&self, kind: &str, content: &Value) -> bool {
        self.source.lock().is_ok_and(|source| {
            source.as_ref().is_some_and(|source| {
                let known = if kind == SHARING_EVENT {
                    &source.sharing
                } else {
                    &source.my_profile
                };
                known == content
            })
        })
    }
}

/// The public fields on the server.
async fn there(client: &Client, own: &matrix_sdk::ruma::UserId) -> Result<Published> {
    let response = match crate::other_servers::profile(client, own).await {
        Ok(response) => response,
        Err(err)
            if err.client_api_error_kind()
                == Some(&matrix_sdk::ruma::api::error::ErrorKind::NotFound) =>
        {
            return Ok(Published::default());
        }
        Err(err) => return Err(crate::tasks::error(err)),
    };
    Ok(Published::of(&response))
}
