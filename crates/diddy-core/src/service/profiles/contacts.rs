//! Hands out the key of a profile that is for contacts, and gets those of
//! others; the rules are in [`crate::profile::contacts`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use anyhow::{Context as _, Result};
use matrix_sdk::Client;
use matrix_sdk::RoomState;
use matrix_sdk::deserialized_responses::EncryptionInfo;
use matrix_sdk::ruma::api::client::to_device::send_event_to_device::v3::Request;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::events::{AnyToDeviceEvent, AnyToDeviceEventContent};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::to_device::DeviceIdOrAllDevices;
use matrix_sdk::ruma::{OwnedUserId, RoomId, TransactionId, UserId};
use serde_json::{Value, json};
use tracing::{debug, warn};
use web_time::Instant;

use super::Core;
use crate::account_lists::fetch;
use crate::direct::{DIRECT_EVENT, from_content, is_direct_chat};
use crate::profile::contacts::{
    Circle, Contacts, KEY_EVENT, KEY_REQUEST_EVENT, KnownKeys, ProfileKey, answer, key_content,
    received_key, refresh, to_tell,
};
use crate::profile::sharing::{Audience, SHARING_EVENT};
use crate::shared_rooms::joined_memberships;

/// Where the state store keeps the keys of other people's profiles.
const KEYS: &[u8] = b"app.diddy.profile_keys";
/// The same key is asked for again after this long: whoever has it may have
/// been away, or did not see us as a contact.
const ASK_AGAIN: Duration = Duration::from_secs(10 * 60);
/// Requests of one person sooner than this after another are not answered.
const ANSWER_AGAIN: Duration = Duration::from_secs(20);

/// When something was done last, to not do it too often.
#[derive(Default)]
pub(super) struct Recently(std::sync::Mutex<HashMap<String, Instant>>);

impl Recently {
    /// Whether `what` may be done now, `every` so often; notes that it is.
    fn may(&self, what: String, every: Duration) -> bool {
        let Ok(mut done) = self.0.lock() else {
            return false;
        };
        done.retain(|_, at| at.elapsed() < ASK_AGAIN);
        if done.get(&what).is_some_and(|at| at.elapsed() < every) {
            return false;
        }
        done.insert(what, Instant::now());
        true
    }

    pub(super) fn clear(&self) {
        if let Ok(mut done) = self.0.lock() {
            done.clear();
        }
    }
}

/// The keys of other people's profiles.
pub(super) async fn known_keys(client: &Client) -> KnownKeys {
    let stored = client.state_store().get_custom_value(KEYS).await;
    let stored = stored.ok().flatten();
    let stored = stored.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    KnownKeys::from_json(&stored.unwrap_or(Value::Null))
}

/// Whether `user` is in one of our direct chats, as far as the store knows.
fn is_in_direct_chat(client: &Client, user: &UserId) -> bool {
    client.joined_rooms().iter().any(|room| {
        let mut targets = room.direct_targets().into_iter();
        targets.any(|target| target.as_str() == user.as_str())
    })
}

async fn contacts(client: &Client) -> Result<Contacts> {
    let me = client.user_id().context("not logged in")?;
    let direct = from_content(&fetch(client, DIRECT_EVENT).await?)?;
    let users: Vec<OwnedUserId> = (direct.keys())
        .filter_map(|user| UserId::parse(user).ok())
        .filter(|user| user != me)
        .collect();
    let memberships = joined_memberships(client, &users).await;
    let mut contacts = Contacts::default();
    for user in &users {
        if client.is_user_ignored(user).await {
            continue;
        }
        for room_id in direct.get(user.as_str()).into_iter().flatten() {
            let room = RoomId::parse(room_id).ok().and_then(|id| {
                // Not there: sync has not brought it yet.
                client.get_room(&id).map(|room| (id, room))
            });
            let membership = match &room {
                None => None,
                Some((_, room)) if room.state() != RoomState::Joined => continue,
                Some((_, room)) if !is_direct_chat(true, room.active_members_count()) => continue,
                Some((id, _)) => (memberships.iter())
                    .find(|entry| entry.room_id == *id && entry.user_id == *user)
                    .map(|entry| &entry.membership),
            };
            match membership {
                Some(MembershipState::Join) => contacts.people.insert(user.to_string()),
                Some(_) => continue,
                None => contacts.unclear.insert(user.to_string()),
            };
        }
    }
    Ok(contacts)
}

impl Core {
    /// The account data `sharing` with a key for exactly the contacts, if the
    /// profile is for them. Those who need the key are sent it.
    pub(super) async fn with_circle(&self, client: &Client, sharing: Value) -> Result<Value> {
        let contacts = match Audience::of(&sharing) {
            Audience::Contacts => contacts(client).await?,
            _ => Contacts::default(),
        };
        let new = ProfileKey::new(rand::random());
        if refresh(&sharing, &contacts, &new).is_none() {
            return Ok(sharing);
        }
        let changed = self
            .change_account_list(client, SHARING_EVENT, move |current| {
                Ok(refresh(current, &contacts, &new))
            })
            .await?;
        let after = match changed {
            Some(after) => after,
            None => fetch(client, SHARING_EVENT).await?,
        };
        let tell = to_tell(&sharing, &after);
        if let (false, Some(circle)) = (tell.is_empty(), Circle::of(&after))
            && let Some(me) = client.user_id().map(ToString::to_string)
        {
            let (core, client) = (self.clone(), client.clone());
            self.spawn(async move {
                core.send_key(&client, &tell, &me, &circle.key).await;
            });
        }
        Ok(after)
    }

    /// Sends the key of `owner`'s profile to all devices of `users`. Whoever
    /// does not get it asks for it.
    async fn send_key(
        &self,
        client: &Client,
        users: &BTreeSet<String>,
        owner: &str,
        key: &ProfileKey,
    ) {
        let encryption = client.encryption();
        let own = client.device_id();
        let mut devices = Vec::new();
        for user in users.iter().filter_map(|user| UserId::parse(user).ok()) {
            let mut found = encryption.get_user_devices(&user).await.ok();
            if found
                .as_ref()
                .is_none_or(|found| found.devices().next().is_none())
            {
                // Also brings their devices.
                if let Err(err) = encryption.request_user_identity(&user).await {
                    debug!("no devices of {user}: {err:#}");
                }
                found = encryption.get_user_devices(&user).await.ok();
            }
            let found = found.into_iter();
            devices.extend(found.flat_map(|found| found.devices().collect::<Vec<_>>()));
        }
        devices.retain(|device| {
            Some(device.device_id()) != own || Some(device.user_id()) != client.user_id()
        });
        if devices.is_empty() {
            return;
        }
        let Ok(content) = Raw::new(&key_content(owner, key)) else {
            return;
        };
        let sent = diddy_to_device::send_encrypted(
            client,
            devices.iter().collect(),
            KEY_EVENT,
            content.cast_unchecked::<AnyToDeviceEventContent>(),
            self.to_device_strategy(),
        );
        match sent.await {
            Ok(failed) if failed.is_empty() => {}
            Ok(failed) => debug!("{} devices did not get a profile key", failed.len()),
            Err(err) => warn!("sending a profile key failed: {err:#}"),
        }
    }

    /// Asks the devices of `owner` and our own other ones for the key `id` of
    /// a profile that is for contacts, if we are in a direct chat with them.
    pub(super) fn ask_for_key(&self, client: &Client, owner: &UserId, id: &str) {
        let asked = &self.inner.profiles.asked;
        if !is_in_direct_chat(client, owner) || !asked.may(format!("{owner} {id}"), ASK_AGAIN) {
            return;
        }
        let (client, owner) = (client.clone(), owner.to_owned());
        let content = json!({ "user": owner, "id": id });
        self.spawn(async move {
            if let Err(err) = send_request(&client, &owner, &content).await {
                debug!("asking for the profile key of {owner} failed: {err:#}");
            }
        });
    }

    /// Listens for keys and for those who ask for one.
    pub(in crate::service) fn watch_profile_keys(&self, client: &Client) {
        // Weak: the client stores its handlers (see `WeakCore`).
        let core = self.downgrade();
        client.add_event_handler(
            move |event: Raw<AnyToDeviceEvent>,
                  encryption: Option<EncryptionInfo>,
                  client: Client| {
                let core = core.clone();
                async move {
                    let kind = event.get_field::<String>("type").ok().flatten();
                    let is_key = kind.as_deref() == Some(KEY_EVENT);
                    if !is_key && kind.as_deref() != Some(KEY_REQUEST_EVENT) {
                        return;
                    }
                    let (Some(core), Ok(Some(sender)), Ok(Some(content))) = (
                        core.upgrade(),
                        event.get_field::<OwnedUserId>("sender"),
                        event.get_field::<Value>("content"),
                    ) else {
                        return;
                    };
                    // Not in the handler: sync would wait for the server.
                    let worker = core.clone();
                    core.spawn(async move {
                        if !is_key {
                            if let Err(err) = worker.answer(&client, sender, content).await {
                                warn!("answering a request for a profile key failed: {err:#}");
                            }
                        } else if encryption.is_some_and(|info| info.sender == sender) {
                            worker.take_key(&client, &sender, &content).await;
                        }
                    });
                }
            },
        );
    }

    async fn take_key(&self, client: &Client, sender: &UserId, content: &Value) {
        let Some(me) = client.user_id() else { return };
        let Some((user, key)) = received_key(content, sender.as_str(), me.as_str()) else {
            return;
        };
        {
            let _keeping = self.inner.profiles.keeping_keys.lock().await;
            let mut known = known_keys(client).await;
            if !known.add(&user, key) {
                return;
            }
            let bytes = known.to_json().to_string().into_bytes();
            let store = client.state_store();
            if let Err(err) = store.set_custom_value_no_read(KEYS, bytes).await {
                warn!("keeping a profile key failed: {err:#}");
            }
        }
        // The profile that was closed until now.
        if let Err(err) = self.request_profile(user, true).await {
            debug!("reading a profile for contacts failed: {err:#}");
        }
    }

    async fn answer(&self, client: &Client, sender: OwnedUserId, content: Value) -> Result<()> {
        let me = client.user_id().context("not logged in")?;
        let is_own = sender == me;
        let answered = &self.inner.profiles.answered;
        if !(is_own || is_in_direct_chat(client, &sender))
            || !answered.may(format!("{sender} {}", content["user"]), ANSWER_AGAIN)
        {
            return Ok(());
        }
        let mut sharing = Value::Null;
        if content["user"] == me.as_str() {
            // Who asks may be a contact since a moment ago.
            let _writing = self.inner.profiles.writing.lock().await;
            self.publish_own_profile(client).await?;
            sharing = fetch(client, SHARING_EVENT).await?;
        }
        let known = known_keys(client).await;
        let found = answer(&content, sender.as_str(), me.as_str(), &sharing, &known);
        if let Some((owner, key)) = found {
            let to = BTreeSet::from([sender.to_string()]);
            self.send_key(client, &to, &owner, &key).await;
        }
        Ok(())
    }
}

/// In the clear: it says no more than that we have a direct chat with them,
/// which the servers know. The answer is encrypted.
async fn send_request(client: &Client, owner: &UserId, content: &Value) -> Result<()> {
    let me = client.user_id().context("not logged in")?;
    let content = Raw::new(content)?.cast_unchecked::<AnyToDeviceEventContent>();
    let to_all = BTreeMap::from([(DeviceIdOrAllDevices::AllDevices, content)]);
    let messages = BTreeMap::from([(owner.to_owned(), to_all.clone()), (me.to_owned(), to_all)]);
    let request = Request::new_raw(KEY_REQUEST_EVENT.into(), TransactionId::new(), messages);
    client.send(request).await.map_err(crate::tasks::error)?;
    Ok(())
}
