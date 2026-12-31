//! Giving, taking and checking badges; the rules are in
//! [`crate::profile::badges`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use futures_util::StreamExt as _;
use matrix_sdk::Client;
use matrix_sdk::ruma::api::client::to_device::send_event_to_device::v3::Request;
use matrix_sdk::ruma::events::{AnyToDeviceEvent, AnyToDeviceEventContent};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::to_device::DeviceIdOrAllDevices;
use matrix_sdk::ruma::{OwnedUserId, TransactionId, UserId};
use serde_json::json;
use tracing::{debug, warn};

use super::{Core, CoreFuture, ask_for_profile, now_ms, publish};
use crate::account_lists::fetch;
use crate::profile::badges::{
    self, BADGE_GIVEN_EVENT, BadgeEdit, BadgeReceipt, Badges, accept, badges_for_user, own_badges,
};
use crate::profile::sharing::SHARING_EVENT;
use crate::profile::{Badge, UserProfile};
use crate::shared_rooms::{joined_memberships, rooms_joined_by};

impl Core {
    /// The badges the user can give or take off.
    pub fn badge_library(&self) -> CoreFuture<Vec<Badge>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let me = client.user_id().context("not logged in")?;
            let field = own_badges(&fetch(&client, SHARING_EVENT).await?);
            let own = UserProfile {
                user_id: me.to_string(),
                ..UserProfile::default()
            };
            let held = core.confirmed_badges(&client, &own, &field).await;
            Ok(badges::library(me.as_str(), &field, held))
        })
    }

    pub fn update_badge(&self, edit: BadgeEdit) -> CoreFuture<BadgeReceipt> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let me = client.user_id().context("not logged in")?;
            let write = badges::prepare(edit, me.as_str(), now_ms(), rand::random())?;
            let recipient = UserId::parse(&write.recipient)?;
            let to_somebody_else = write.to_somebody_else();
            let receipt = BadgeReceipt {
                recipient: write.recipient.clone(),
                id: write.id.clone(),
            };
            let profiles = &core.inner.profiles;
            let _writing = profiles.writing.lock().await;
            ensure!(
                !to_somebody_else || publish::supported(&client).await?,
                diddy_i18n::t!(
                    "Your homeserver does not support Diddy profiles, so others could not see that this badge is from you."
                )
            );
            let changed = core
                .change_account_list(&client, SHARING_EVENT, move |sharing| {
                    write.put_into(sharing)
                })
                .await?;
            if let Some(sharing) = changed {
                profiles.saw_giver(me.as_str(), Arc::new(own_badges(&sharing)));
            }
            core.publish_own_profile(&client)
                .await
                .context(diddy_i18n::t!(
                    "Saved to your account, but others do not see the change yet."
                ))?;
            if to_somebody_else && let Err(err) = tell(&client, &recipient).await {
                // They find it when they next see the giver's profile.
                warn!("telling {recipient} of a badge failed: {err:#}");
            }
            profiles.invalidate(&receipt.recipient);
            Ok(receipt)
        })
    }

    /// The badges of `profile`, whose badge field is `field`, that the ones
    /// who gave them confirm.
    pub(super) async fn confirmed_badges(
        &self,
        client: &Client,
        profile: &UserProfile,
        field: &Badges,
    ) -> Vec<Badge> {
        let shown = profile.diddy.as_ref().map(|diddy| &diddy.shown_badges[..]);
        let shown = shown.unwrap_or_default();
        let profiles = &self.inner.profiles;
        let givers: HashMap<String, Arc<Badges>> =
            futures_util::stream::iter(field.givers(&profile.user_id, shown))
                .map(|giver| async move {
                    if let Some(known) = profiles.giver(&giver) {
                        return Some((giver, known));
                    }
                    let user = UserId::parse(&giver).ok()?;
                    match ask_for_profile(client, &user).await {
                        Ok(answer) => {
                            let badges = Arc::new(answer.badges);
                            profiles.saw_giver(&giver, badges.clone());
                            Some((giver, badges))
                        }
                        Err(err) => {
                            debug!("no profile of {giver}, who gave a badge: {err:#}");
                            None
                        }
                    }
                })
                .buffer_unordered(4)
                .filter_map(std::future::ready)
                .collect()
                .await;
        badges_for_user(&profile.user_id, shown, field, &givers)
    }

    /// Puts the badges that `giver`, whose badge field is `theirs`, gave the
    /// signed-in user on their profile. Only from people they share a room
    /// with: a badge has a name somebody else chose.
    pub(super) fn take_badges_from(&self, client: &Client, giver: &UserId, theirs: Arc<Badges>) {
        let Some(me) = client.user_id().map(ToOwned::to_owned) else {
            return;
        };
        let profiles = &self.inner.profiles;
        if !theirs.is_empty() {
            profiles.saw_giver(giver.as_str(), theirs.clone());
        }
        let news = profiles.source.lock().is_ok_and(|source| {
            let sharing = source.as_ref().map(|source| &source.sharing);
            // Not known yet: they are looked at again once it is.
            sharing.is_some_and(|sharing| {
                accept(sharing, me.as_str(), giver.as_str(), &theirs).is_some()
            })
        });
        if !news {
            return;
        }
        let (core, client, giver) = (self.clone(), client.clone(), giver.to_owned());
        self.spawn(async move {
            if let Err(err) = core.take_badges(&client, me, giver, theirs).await {
                warn!("taking a badge failed: {err:#}");
            }
        });
    }

    pub(super) async fn take_badges(
        &self,
        client: &Client,
        me: OwnedUserId,
        giver: OwnedUserId,
        theirs: Arc<Badges>,
    ) -> Result<()> {
        if !knows(client, &giver).await {
            return Ok(());
        }
        let own = me.to_string();
        {
            let _writing = self.inner.profiles.writing.lock().await;
            let taken = self
                .change_account_list(client, SHARING_EVENT, move |sharing| {
                    Ok(accept(sharing, me.as_str(), giver.as_str(), &theirs))
                })
                .await?;
            if taken.is_none() {
                return Ok(());
            }
            self.publish_own_profile(client).await?;
        }
        self.request_profile(own, true).await
    }

    /// Looks at the profile of whoever says that they gave us a badge.
    pub(in crate::service) fn watch_given_badges(&self, client: &Client) {
        // Weak: the client stores its handlers (see `WeakCore`).
        let core = self.downgrade();
        client.add_event_handler(move |event: Raw<AnyToDeviceEvent>, client: Client| {
            let core = core.clone();
            async move {
                if event.get_field::<String>("type").ok().flatten().as_deref()
                    != Some(BADGE_GIVEN_EVENT)
                {
                    return;
                }
                let (Some(core), Ok(Some(giver))) =
                    (core.upgrade(), event.get_field::<OwnedUserId>("sender"))
                else {
                    return;
                };
                // Not in the handler: sync would wait for the server.
                let looker = core.clone();
                core.spawn(async move {
                    let Ok(_slot) = looker.inner.profiles.refreshes.extra.acquire().await else {
                        return;
                    };
                    if !knows(&client, &giver).await {
                        return;
                    }
                    match ask_for_profile(&client, &giver).await {
                        Ok(answer) => {
                            looker.take_badges_from(&client, &giver, Arc::new(answer.badges));
                        }
                        Err(err) => debug!("no profile of {giver}, who gave a badge: {err:#}"),
                    }
                });
            }
        });
    }
}

/// Whether the user shares a room with `other` and has not blocked them.
async fn knows(client: &Client, other: &UserId) -> bool {
    let rooms = joined_memberships(client, &[other.to_owned()]).await;
    let shares_a_room = rooms_joined_by(&rooms, other).next().is_some();
    shares_a_room && !client.is_user_ignored(other).await
}

/// Tells all devices of `recipient` to look at our profile. In the clear: it
/// says no more than the public profile does.
pub(super) async fn tell(client: &Client, recipient: &UserId) -> Result<()> {
    let content = Raw::new(&json!({}))?.cast_unchecked::<AnyToDeviceEventContent>();
    let devices = BTreeMap::from([(DeviceIdOrAllDevices::AllDevices, content)]);
    let messages = BTreeMap::from([(recipient.to_owned(), devices)]);
    let request = Request::new_raw(BADGE_GIVEN_EVENT.into(), TransactionId::new(), messages);
    client.send(request).await.map_err(crate::tasks::error)?;
    Ok(())
}
