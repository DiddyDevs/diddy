//! The Matrix side: watch messages travel as to-device events of type
//! `app.diddy.watch_together` to the devices of the call, encrypted for the devices whose keys
//! we know and in the clear for the rest. Thin glue; the rules are in `protocol`.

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

use super::protocol::{
    CallDevice, WATCH_EVENT, WatchMessage, parse_watch_message, split_by_known_devices,
};

/// A watch message of one room and who sent it (as the event says; for an encrypted event that
/// is the verified sender of the decrypted one).
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub sender: String,
    pub message: WatchMessage,
}

/// Reads a to-device event; `None` unless it is a valid watch message of `room`.
pub(super) fn parse_event(event: &Value, room: &str) -> Option<Incoming> {
    if event.get("type")?.as_str()? != WATCH_EVENT {
        return None;
    }
    let sender = event.get("sender")?.as_str()?;
    let message = parse_watch_message(event.get("content")?)?;
    (message.room() == room).then(|| Incoming {
        sender: sender.to_owned(),
        message,
    })
}

/// Listens for watch messages of `room`; dropping the guard stops it.
pub(super) fn listen(
    client: &Client,
    room: String,
) -> (EventHandlerDropGuard, async_channel::Receiver<Incoming>) {
    let (sender, receiver) = async_channel::bounded(64);
    let handle = client.add_event_handler(move |event: Raw<AnyToDeviceEvent>| {
        let incoming = serde_json::from_str::<Value>(event.json().get())
            .ok()
            .and_then(|event| parse_event(&event, &room));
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
pub(super) async fn send(client: &Client, content: &Value, recipients: &[CallDevice]) {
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
                WATCH_EVENT,
                raw.clone().cast_unchecked::<AnyToDeviceEventContent>(),
                CollectStrategy::AllDevices,
            )
            .await
        {
            Ok(failed) if !failed.is_empty() => {
                tracing::warn!(
                    "watch together: {} device(s) did not get the encrypted message",
                    failed.len()
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!("watch together: could not send encrypted: {error}"),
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
        let request = Request::new_raw(WATCH_EVENT.into(), TransactionId::new(), messages);
        if let Err(error) = client.send(request).await {
            tracing::warn!("watch together: could not send: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::watch_together::protocol::request_content;

    #[test]
    fn only_watch_messages_of_the_room_are_taken() {
        let event = |kind: &str, content: Value| json!({"type": kind, "sender": "@a:x", "content": content});
        let ok = parse_event(&event(WATCH_EVENT, request_content("!r:x")), "!r:x").unwrap();
        assert_eq!(ok.sender, "@a:x");
        assert_eq!(
            ok.message,
            WatchMessage::Request {
                room: "!r:x".into()
            }
        );
        assert!(parse_event(&event(WATCH_EVENT, request_content("!r:x")), "!other:x").is_none());
        assert!(
            parse_event(
                &event("app.diddy.agent_voice", request_content("!r:x")),
                "!r:x"
            )
            .is_none()
        );
        assert!(parse_event(&event(WATCH_EVENT, json!({"v": 1})), "!r:x").is_none());
        assert!(
            parse_event(
                &json!({"type": WATCH_EVENT, "content": request_content("!r:x")}),
                "!r:x"
            )
            .is_none()
        );
    }
}
