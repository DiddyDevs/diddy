//! Media keys over to-device messages.

use std::collections::{BTreeSet, HashSet};

use diddy_rtc::port::{DeviceAddress, Failure, KeyMessage, Reply, SecretContent};
use matrix_sdk::Client;
use matrix_sdk::deserialized_responses::EncryptionInfo;
use matrix_sdk::encryption::identities::{Device, UserIdentity};
use matrix_sdk::ruma::{OwnedDeviceId, OwnedUserId, UserId, serde::Raw};
use matrix_sdk_base::crypto::CollectStrategy;
use serde_json::Value;

use super::rules::{DeviceTrust, key_sender, may_exchange};
use super::{KeyTrust, json_of, sdk_failure};

/// Encrypts `content` for each of `to`. Who cannot or may not be served is among the failed.
pub(super) async fn send(
    client: &Client,
    trust: KeyTrust,
    event_type: &str,
    content: Value,
    to: Vec<DeviceAddress>,
) -> Result<Reply, Failure> {
    let to: Vec<DeviceAddress> = to
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let encryption = client.encryption();
    if trust == KeyTrust::VerifiedOnly {
        let own = encryption
            .get_own_device()
            .await
            .map_err(|error| Failure::Refused(error.to_string()))?;
        if !own.is_some_and(|device| device.is_cross_signed_by_owner()) {
            return Ok(Reply::Delivered { failed: to });
        }
    }
    let mut asked = HashSet::new();
    let mut failed = Vec::new();
    let mut devices: Vec<Device> = Vec::new();
    for address in &to {
        match device(client, address, &mut asked).await {
            Some(device) if allowed(client, trust, &device).await => devices.push(device),
            _ => failed.push(address.clone()),
        }
    }
    if devices.is_empty() {
        return Ok(Reply::Delivered { failed });
    }
    let content = Raw::new(&content)
        .map_err(|error| Failure::Refused(error.to_string()))?
        .cast_unchecked();
    let strategy = match trust {
        KeyTrust::AllDevices => CollectStrategy::AllDevices,
        KeyTrust::VerifiedOnly => CollectStrategy::IdentityBasedStrategy,
    };
    let unreached: Vec<(OwnedUserId, OwnedDeviceId)> = diddy_to_device::send_encrypted(
        client,
        devices.iter().collect(),
        event_type,
        content,
        strategy,
    )
    .await
    .map_err(|error| sdk_failure(&error, false))?;
    failed.extend(unreached.into_iter().map(|(user, device)| DeviceAddress {
        user_id: user.to_string(),
        device_id: device.to_string(),
    }));
    Ok(Reply::Delivered { failed })
}

/// The device, after asking the server once per user for those that are not known.
async fn device(
    client: &Client,
    address: &DeviceAddress,
    asked: &mut HashSet<OwnedUserId>,
) -> Option<Device> {
    let user = UserId::parse(&address.user_id).ok()?;
    let device = OwnedDeviceId::from(address.device_id.as_str());
    let encryption = client.encryption();
    if let Some(found) = encryption.get_device(&user, &device).await.ok()? {
        return Some(found);
    }
    if asked.insert(user.clone())
        && let Err(error) = encryption.request_user_identity(&user).await
    {
        tracing::debug!("could not ask for the devices of {user}: {error}");
    }
    encryption.get_device(&user, &device).await.ok()?
}

/// What we know of a user's identity. If the store fails, they count as verified, which lets an
/// unsigned device through nowhere.
async fn identity_trust(client: &Client, user: &UserId) -> DeviceTrust {
    let identity: Option<Option<UserIdentity>> =
        client.encryption().get_user_identity(user).await.ok();
    match identity {
        None => DeviceTrust {
            user_verified: true,
            ..DeviceTrust::default()
        },
        Some(None) => DeviceTrust::default(),
        Some(Some(identity)) => DeviceTrust {
            cross_signed: false,
            user_verified: identity.is_verified() || identity.was_previously_verified(),
            violation: identity.has_verification_violation(),
        },
    }
}

async fn allowed(client: &Client, trust: KeyTrust, device: &Device) -> bool {
    if device.is_blacklisted() {
        return false;
    }
    let facts = DeviceTrust {
        cross_signed: device.is_cross_signed_by_owner(),
        ..identity_trust(client, device.user_id()).await
    };
    may_exchange(trust, facts)
}

/// A to-device event with a key, with whether it may be taken.
pub(super) async fn received<T>(
    client: &Client,
    trust: KeyTrust,
    raw: &Raw<T>,
    info: Option<&EncryptionInfo>,
) -> Option<KeyMessage> {
    let mut json = json_of(raw)?;
    let sender = json["sender"].as_str()?.to_owned();
    let user_verified = match UserId::parse(&sender) {
        Ok(user) => identity_trust(client, &user).await.user_verified,
        Err(_) => true,
    };
    Some(KeyMessage {
        from: key_sender(info, &sender, user_verified, trust),
        content: SecretContent(json.get_mut("content")?.take()),
        sender,
    })
}
