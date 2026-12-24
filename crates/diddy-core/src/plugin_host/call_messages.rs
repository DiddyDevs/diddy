//! Call messages of plugins: to-device events of the types a plugin's manifest lists
//! (`call-events`, e.g. `app.diddy.watch_together`; only plugin types, see
//! [`is_plugin_event_type`]) to and from the devices of the call,
//! encrypted for the devices whose keys we know and in the clear for the rest, as the previous
//! client did, or only encrypted ([`SendMode`]). Thin glue; what may be sent to whom is checked by `diddy-plugins`.

use std::collections::{BTreeMap, HashSet};

use anyhow::Context as _;
use diddy_plugins::manifest::is_plugin_event_type;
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
#[derive(Clone, PartialEq, Eq)]
pub struct CallMessage {
    pub event_type: String,
    pub sender: String,
    /// The event's `content`, a JSON object, as text.
    pub content: String,
}

/// Without the content, which can be what only the own user may see (a hand of cards):
/// `Debug` output ends up in logs.
impl std::fmt::Debug for CallMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallMessage")
            .field("event_type", &self.event_type)
            .field("sender", &self.sender)
            .field("content", &format_args!("<{} bytes>", self.content.len()))
            .finish()
    }
}

/// Reads a to-device event; `None` unless its type is a plugin's and one of `types`, and it has
/// a sender and an object as content.
pub(crate) fn parse_event(event: &Value, types: &[String]) -> Option<CallMessage> {
    let event_type = event.get("type")?.as_str()?;
    if !is_plugin_event_type(event_type) || !types.iter().any(|wanted| wanted == event_type) {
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

/// The content of a message a plugin sends, which must be a JSON object; an error unless
/// `event_type` is a plugin's (see [`is_plugin_event_type`]).
pub(crate) fn outgoing(event_type: &str, content: &str) -> anyhow::Result<Value> {
    anyhow::ensure!(
        is_plugin_event_type(event_type),
        "{event_type} is not a plugin's event type"
    );
    let content: Value = serde_json::from_str(content).context("the content is no JSON")?;
    anyhow::ensure!(content.is_object(), "the content is no JSON object");
    Ok(content)
}

/// Whether a message may reach a device in plain text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendMode {
    /// Devices whose keys are not known get the message in plain text.
    PreferEncrypted,
    /// Only encrypted: a device whose keys are not known gets nothing.
    EncryptedOnly,
}

/// Splits call devices into those that get the message encrypted (the crypto module knows
/// them) and those that get it plain. Encrypting skips unknown devices without an error, so
/// with [`SendMode::PreferEncrypted`] the rest get it plain: in a call room whose members'
/// keys are not tracked nothing at all would go out otherwise. With
/// [`SendMode::EncryptedOnly`] nothing is ever plain.
pub(crate) fn plan(
    devices: &[CallDevice],
    known: impl Fn(&CallDevice) -> bool,
    mode: SendMode,
) -> (Vec<CallDevice>, Vec<CallDevice>) {
    let (encrypted, mut rest): (Vec<_>, Vec<_>) = devices.iter().cloned().partition(known);
    if mode == SendMode::EncryptedOnly {
        rest.clear();
    }
    (encrypted, rest)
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

/// Sends `content` to `recipients`: encrypted for the devices we know the keys of; what the
/// others get is up to `mode` (see [`plan`]). The keys are looked at here, when sending, so
/// that a device whose keys went away since anybody asked is treated as unknown.
pub(crate) async fn send(
    client: &Client,
    event_type: &str,
    content: &Value,
    recipients: &[CallDevice],
    mode: SendMode,
    strategy: CollectStrategy,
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
    let (_, plain) = plan(recipients, |device| known.contains(device), mode);
    if mode == SendMode::EncryptedOnly && devices.len() < recipients.len() {
        tracing::warn!(
            "call message: no keys for {} device(s), which get nothing",
            recipients.len() - devices.len()
        );
    }

    if !devices.is_empty() {
        let sent = diddy_to_device::send_encrypted(
            client,
            devices.iter().collect(),
            event_type,
            raw.clone().cast_unchecked::<AnyToDeviceEventContent>(),
            strategy,
        )
        .await;
        match sent {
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
        let shown = format!("{ok:?}");
        assert!(
            shown.contains("<7 bytes>") && !shown.contains(r#""v""#),
            "{shown}"
        );
        assert!(parse_event(&event("m.room_key", json!({"v": 1})), &types).is_none());
        assert!(parse_event(&event(WATCH, json!("text")), &types).is_none());
        assert!(parse_event(&json!({"type": WATCH, "content": {}}), &types).is_none());
        let big = json!({"a": "x".repeat(MAX_CONTENT_BYTES)});
        assert!(parse_event(&event(WATCH, big), &types).is_none());
    }

    #[test]
    fn only_plugin_types_go_in_or_out_whatever_was_listed() {
        for kind in [
            // The media keys of a call (`matrix-rtc-core`), room history keys, pushed secrets
            // and Diddy's companion devices.
            "io.element.call.encryption_keys",
            "io.element.msc4268.room_key_bundle",
            "io.element.msc4385.secret.push",
            "app.diddy.call.companion.control",
            "m.room_key",
        ] {
            let event = json!({"type": kind, "sender": "@a:x", "content": {}});
            assert!(parse_event(&event, &[kind.to_owned()]).is_none(), "{kind}");
            assert!(outgoing(kind, "{}").is_err(), "{kind}");
        }
        for kind in [WATCH, "app.diddy.games", "app.diddy.plugin.hello.state"] {
            let event = json!({"type": kind, "sender": "@a:x", "content": {}});
            assert!(parse_event(&event, &[kind.to_owned()]).is_some(), "{kind}");
            assert_eq!(outgoing(kind, "{}").expect(kind), json!({}));
        }
        assert!(outgoing(WATCH, "[]").is_err());
        assert!(outgoing(WATCH, "no").is_err());
    }

    fn three() -> [CallDevice; 3] {
        [
            device("@a:x", "1"),
            device("@b:x", "2"),
            device("@b:x", "3"),
        ]
    }

    #[test]
    fn devices_are_split_by_known_keys() {
        let (encrypted, plain) = plan(&three(), |d| d.device_id != "3", SendMode::PreferEncrypted);
        assert_eq!(encrypted, [device("@a:x", "1"), device("@b:x", "2")]);
        assert_eq!(plain, [device("@b:x", "3")]);
    }

    #[test]
    fn nothing_goes_out_plain_when_only_encrypted() {
        let (encrypted, plain) = plan(&three(), |d| d.device_id != "3", SendMode::EncryptedOnly);
        assert_eq!(encrypted, [device("@a:x", "1"), device("@b:x", "2")]);
        assert!(plain.is_empty());
        // Also when the keys of everybody went away since the plugin asked.
        let (encrypted, plain) = plan(&three(), |_| false, SendMode::EncryptedOnly);
        assert!(encrypted.is_empty());
        assert!(plain.is_empty());
    }
}
