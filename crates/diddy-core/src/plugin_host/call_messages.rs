//! Call messages of plugins: to-device events of the types a plugin's manifest lists
//! (`call-events`, e.g. `app.diddy.watch_together`) to and from the devices of the call,
//! encrypted for the devices whose keys we know and in the clear for the rest, as the previous
//! client did. Thin glue; what may be sent to whom is checked by `diddy-plugins`.

use std::collections::{BTreeMap, HashSet};

use matrix_sdk::{
    Client,
    event_handler::EventHandlerDropGuard,
    ruma::{
        DeviceId, TransactionId, UserId, api::client::to_device::send_event_to_device::v3::Request,
        events::AnyToDeviceEvent, events::AnyToDeviceEventContent, serde::Raw,
        to_device::DeviceIdOrAllDevices,
    },
};
use matrix_sdk_base::crypto::CollectStrategy;
use serde_json::Value;

/// The largest `content` handed to a plugin; Matrix caps to-device requests at 64 KiB.
const MAX_CONTENT_BYTES: usize = 64 * 1024;

/// One device of a call member.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallDevice {
    pub user_id: String,
    pub device_id: String,
}

/// A to-device message of one of the listened types and who sent it (as the event says; for an
/// encrypted event that is the verified sender of the decrypted one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallMessage {
    pub event_type: String,
    pub sender: String,
    /// The event's `content`, a JSON object, as text.
    pub content: String,
}

/// Reads a to-device event; `None` unless its type is one of `types` and it has a sender and
/// an object as content.
pub(crate) fn parse_event(event: &Value, types: &[String]) -> Option<CallMessage> {
    let event_type = event.get("type")?.as_str()?;
    if !types.iter().any(|wanted| wanted == event_type) {
        return None;
    }
    let sender = event.get("sender")?.as_str()?;
    let content = event.get("content").filter(|c| c.is_object())?.to_string();
    (content.len() <= MAX_CONTENT_BYTES).then(|| CallMessage {
        event_type: event_type.to_owned(),
        sender: sender.to_owned(),
        content,
    })
}

/// Splits call devices into those the crypto module knows (they get the encrypted message) and
/// the rest (they get it plain). Encrypting skips unknown devices without an error, so in a
/// call room whose members' keys are not tracked nothing at all would go out.
pub(crate) fn split_by_known_devices(
    devices: &[CallDevice],
    known: impl Fn(&CallDevice) -> bool,
) -> (Vec<CallDevice>, Vec<CallDevice>) {
    devices.iter().cloned().partition(known)
}

/// Listens for to-device messages of `types`; dropping the guard stops it.
pub(crate) fn listen(
    client: &Client,
    types: Vec<String>,
) -> (EventHandlerDropGuard, async_channel::Receiver<CallMessage>) {
    let (sender, receiver) = async_channel::bounded(64);
    let handle = client.add_event_handler(move |event: Raw<AnyToDeviceEvent>| {
        let incoming = serde_json::from_str::<Value>(event.json().get())
            .ok()
            .and_then(|event| parse_event(&event, &types));
        let sender = sender.clone();
        async move {
            if let Some(incoming) = incoming {
                let _ = sender.try_send(incoming);
            }
        }
    });
    (client.event_handler_drop_guard(handle), receiver)
}

/// Sends `content` to `recipients`: encrypted for the devices we know the keys of (an unknown
/// device is skipped by the encryption without an error, so it would get nothing), plain to
/// the others.
pub(crate) async fn send(
    client: &Client,
    event_type: &str,
    content: &Value,
    recipients: &[CallDevice],
) {
    if recipients.is_empty() {
        return;
    }
    let Ok(raw) = Raw::new(content) else {
        return;
    };
    let encryption = client.encryption();
    let mut devices = Vec::new();
    let mut known = HashSet::new();
    for recipient in recipients {
        let (Ok(user), device) = (
            UserId::parse(&recipient.user_id),
            <&DeviceId>::from(recipient.device_id.as_str()),
        ) else {
            continue;
        };
        if let Ok(Some(device)) = encryption.get_device(&user, device).await {
            known.insert(recipient.clone());
            devices.push(device);
        }
    }
    let (_, plain) = split_by_known_devices(recipients, |device| known.contains(device));

    if !devices.is_empty() {
        match encryption
            .encrypt_and_send_raw_to_device(
                devices.iter().collect(),
                event_type,
                raw.clone().cast_unchecked::<AnyToDeviceEventContent>(),
                CollectStrategy::AllDevices,
            )
            .await
        {
            Ok(failed) if !failed.is_empty() => {
                tracing::warn!(
                    "call message: {} device(s) did not get the encrypted message",
                    failed.len()
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!("call message: could not send encrypted: {error}"),
        }
    }

    let mut messages = BTreeMap::new();
    for recipient in plain {
        let Ok(user) = UserId::parse(&recipient.user_id) else {
            continue;
        };
        messages.entry(user).or_insert_with(BTreeMap::new).insert(
            DeviceIdOrAllDevices::DeviceId(recipient.device_id.into()),
            raw.clone().cast_unchecked(),
        );
    }
    if !messages.is_empty() {
        let request = Request::new_raw(event_type.into(), TransactionId::new(), messages);
        if let Err(error) = client.send(request).await {
            tracing::warn!("call message: could not send: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const WATCH: &str = "app.diddy.watch_together";

    fn device(user: &str, device: &str) -> CallDevice {
        CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        }
    }

    #[test]
    fn only_messages_of_the_listened_types_are_taken() {
        let types = vec![WATCH.to_owned()];
        let event = |kind: &str, content: Value| json!({"type": kind, "sender": "@a:x", "content": content});
        let ok = parse_event(&event(WATCH, json!({"v": 1})), &types).unwrap();
        assert_eq!(
            ok,
            CallMessage {
                event_type: WATCH.into(),
                sender: "@a:x".into(),
                content: r#"{"v":1}"#.into(),
            }
        );
        assert!(parse_event(&event("m.room_key", json!({"v": 1})), &types).is_none());
        assert!(parse_event(&event(WATCH, json!("text")), &types).is_none());
        assert!(parse_event(&json!({"type": WATCH, "content": {}}), &types).is_none());
        let big = json!({"a": "x".repeat(MAX_CONTENT_BYTES)});
        assert!(parse_event(&event(WATCH, big), &types).is_none());
    }

    #[test]
    fn devices_are_split_by_known_keys() {
        let devices = [
            device("@a:x", "1"),
            device("@b:x", "2"),
            device("@b:x", "3"),
        ];
        let (encrypted, plain) = split_by_known_devices(&devices, |d| d.device_id != "3");
        assert_eq!(encrypted, [device("@a:x", "1"), device("@b:x", "2")]);
        assert_eq!(plain, [device("@b:x", "3")]);
    }
}
