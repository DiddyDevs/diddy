//! Encrypted to-device messages that are not lost when the access token has just expired (#839).
//!
//! `Encryption::encrypt_and_send_raw_to_device` of matrix-sdk sends around the SDK's token
//! refresh: with an expired token every device is reported as failed, and nothing renews the
//! token until another request is made. Everything that sends such messages goes through
//! [`send_encrypted`] instead. Drop this crate once the SDK sends them with `Client::send`.

use matrix_sdk::{
    Client, Result,
    encryption::identities::Device,
    ruma::{OwnedDeviceId, OwnedUserId, events::AnyToDeviceEventContent, serde::Raw},
};
use matrix_sdk_base::crypto::CollectStrategy;

/// `Encryption::encrypt_and_send_raw_to_device`, sent once more to the devices that did not
/// get the message if the access token turns out to have expired. Returns the devices that
/// did not get it in the end.
pub async fn send_encrypted(
    client: &Client,
    devices: Vec<&Device>,
    event_type: &str,
    content: Raw<AnyToDeviceEventContent>,
    strategy: CollectStrategy,
) -> Result<Vec<(OwnedUserId, OwnedDeviceId)>> {
    let encryption = client.encryption();
    let token = access_token(client);
    let failed = encryption
        .encrypt_and_send_raw_to_device(
            devices.clone(),
            event_type,
            content.clone(),
            strategy.clone(),
        )
        .await?;
    if failed.is_empty() {
        return Ok(failed);
    }
    // An ordinary request renews a token that the server rejected.
    if let Err(error) = client.whoami().await {
        tracing::debug!("to-device {event_type}: not sending again: {error}");
        return Ok(failed);
    }
    if access_token(client) == token {
        // The devices failed for another reason.
        return Ok(failed);
    }
    let again = only_failed(devices, &failed, |device| {
        (device.user_id().to_owned(), device.device_id().to_owned())
    });
    match encryption
        .encrypt_and_send_raw_to_device(again, event_type, content, strategy)
        .await
    {
        Ok(failed) => Ok(failed),
        // The others got the first one: not an error of the whole send.
        Err(error) => {
            tracing::warn!("to-device {event_type}: sending again failed: {error}");
            Ok(failed)
        }
    }
}

fn access_token(client: &Client) -> Option<String> {
    client.session_tokens().map(|tokens| tokens.access_token)
}

/// The devices to send to again: those that did not get the message, so that no device gets it
/// twice.
fn only_failed<D, K: PartialEq>(devices: Vec<D>, failed: &[K], id: impl Fn(&D) -> K) -> Vec<D> {
    devices
        .into_iter()
        .filter(|device| failed.contains(&id(device)))
        .collect()
}

#[cfg(test)]
mod tests;
