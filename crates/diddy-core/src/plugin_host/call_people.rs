//! The people of a call for plugins: their names as the call view shows them, and whose
//! devices a message can reach encrypted. Thin glue; when to ask and what a plugin gets are
//! decided by `diddy-ui` and `diddy-plugins`.

use std::collections::HashSet;

use crate::tasks::task::JoinHandle;
use anyhow::Context as _;
use futures_util::StreamExt as _;
use matrix_sdk::{
    Client,
    ruma::{DeviceId, RoomId, UserId},
};
use tracing::warn;

use super::CallDevice;
use crate::membership::shown_name;
use crate::{Core, CoreFuture};

/// What [`Core::call_people`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallPeople {
    /// `(user id, name)` of those the room knows.
    pub names: Vec<(String, String)>,
    /// The devices a message can reach encrypted.
    pub reachable: Vec<CallDevice>,
}

/// Whether a message can be encrypted for a device in the key store.
pub(crate) fn can_encrypt_to(blacklisted: bool, deleted: bool, has_key: bool) -> bool {
    has_key && !blacklisted && !deleted
}

/// Told about users whose devices changed. Dropping it stops listening.
pub struct DeviceKeyChanges {
    receiver: async_channel::Receiver<HashSet<String>>,
    task: JoinHandle<()>,
}

impl DeviceKeyChanges {
    pub fn receiver(&self) -> async_channel::Receiver<HashSet<String>> {
        self.receiver.clone()
    }
}

impl Drop for DeviceKeyChanges {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn reachable(client: &Client, devices: Vec<CallDevice>) -> Vec<CallDevice> {
    let encryption = client.encryption();
    let mut found = Vec::new();
    for device in devices {
        let Ok(user) = UserId::parse(&device.user_id) else {
            continue;
        };
        let id = <&DeviceId>::from(device.device_id.as_str());
        if let Ok(Some(keys)) = encryption.get_device(&user, id).await
            && can_encrypt_to(
                keys.is_blacklisted(),
                keys.is_deleted(),
                keys.curve25519_key().is_some(),
            )
        {
            found.push(device);
        }
    }
    found
}

async fn names(
    client: &Client,
    room_id: &str,
    users: Vec<String>,
) -> anyhow::Result<Vec<(String, String)>> {
    let room = client
        .get_room(&RoomId::parse(room_id)?)
        .context("unknown room")?;
    let mut names = Vec::new();
    for id in users {
        let Ok(user) = UserId::parse(&id) else {
            continue;
        };
        // What is here already, else the members are fetched.
        let member = match room.get_member_no_sync(&user).await {
            Ok(Some(member)) => Some(member),
            _ => room.get_member(&user).await.unwrap_or_else(|err| {
                warn!("cannot fetch a member of the call: {err:#}");
                None
            }),
        };
        if let Some(member) = member {
            let name = crate::visible_text::clean_name(member.display_name());
            let name = shown_name(name.as_deref(), &id).to_owned();
            names.push((id, name));
        }
    }
    Ok(names)
}

impl Core {
    /// The names of `users` in `room_id` and which of `devices` a message can reach
    /// encrypted, from the keys on this device.
    pub fn call_people(
        &self,
        room_id: String,
        users: Vec<String>,
        devices: Vec<CallDevice>,
    ) -> CoreFuture<CallPeople> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let reachable = reachable(&client, devices).await;
            let names = names(&client, &room_id, users).await.unwrap_or_else(|err| {
                warn!("cannot name the people of the call: {err:#}");
                Vec::new()
            });
            Ok(CallPeople { names, reachable })
        })
    }

    /// Asks the homeserver for the device keys of `users` and keeps them. One user's failure
    /// does not stop the others.
    pub fn fetch_device_keys(&self, users: Vec<String>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let encryption = client.encryption();
            let mut failed = 0;
            for user in users {
                let Ok(user) = UserId::parse(&user) else {
                    continue;
                };
                // The one call of the SDK that queries the keys of any user.
                if let Err(err) = encryption.request_user_identity(&user).await {
                    warn!("a key query failed: {err:#}");
                    failed += 1;
                }
            }
            anyhow::ensure!(failed == 0, "{failed} key queries failed");
            Ok(())
        })
    }

    /// Listens for new and changed devices.
    pub fn device_key_changes(&self) -> DeviceKeyChanges {
        let (sender, receiver) = async_channel::bounded(16);
        let core = self.clone();
        let task = self.spawn(async move {
            let Ok(client) = core.client().await else {
                return;
            };
            let Ok(changes) = client.encryption().devices_stream().await else {
                return;
            };
            let mut changes = std::pin::pin!(changes);
            while let Some(update) = changes.next().await {
                let users = update
                    .new
                    .keys()
                    .chain(update.changed.keys())
                    .map(ToString::to_string)
                    .collect();
                if sender.send(users).await.is_err() {
                    return;
                }
            }
        });
        DeviceKeyChanges { receiver, task }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_device_with_a_key_that_is_not_blocked_can_be_encrypted_to() {
        assert!(can_encrypt_to(false, false, true));
        assert!(!can_encrypt_to(false, false, false));
        assert!(!can_encrypt_to(true, false, true));
        assert!(!can_encrypt_to(false, true, true));
    }
}
