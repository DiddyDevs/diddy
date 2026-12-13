//! Ephemeral, per-call dictation indicators shared with previous Diddy clients.
use std::collections::BTreeMap;

use matrix_sdk::ruma::{
    TransactionId, UserId, api::client::to_device::send_event_to_device::v3::Request,
    events::AnyToDeviceEvent, serde::Raw, to_device::DeviceIdOrAllDevices,
};
use serde::Deserialize;

use crate::Core;

const EVENT: &str = "app.diddy.agent_voice";

#[derive(Deserialize)]
pub struct AgentVoiceStatus {
    pub sender: String,
    pub content: AgentVoiceContent,
}

#[derive(Deserialize)]
pub struct AgentVoiceContent {
    pub room_id: String,
    pub active: bool,
    pub ts: u64,
}

fn parse(event: &Raw<AnyToDeviceEvent>, room: &str) -> Option<AgentVoiceStatus> {
    if event.get_field::<String>("type").ok()?? != EVENT {
        return None;
    }
    let status: AgentVoiceStatus = serde_json::from_str(event.json().get()).ok()?;
    (status.content.room_id == room).then_some(status)
}

impl Core {
    /// Dropping the receiver removes the SDK handler, including on opt-out.
    pub fn agent_voice(&self, room: String) -> async_channel::Receiver<AgentVoiceStatus> {
        let (sender, receiver) = async_channel::bounded(64);
        let core = self.clone();
        self.spawn(async move {
            let Ok(client) = core.client().await else {
                return;
            };
            let tx = sender.clone();
            let handle = client.add_event_handler(move |event: Raw<AnyToDeviceEvent>| {
                let status = parse(&event, &room);
                let tx = tx.clone();
                async move {
                    if let Some(status) = status {
                        let _ = tx.try_send(status);
                    }
                }
            });
            let _guard = client.event_handler_drop_guard(handle);
            sender.closed().await;
        });
        receiver
    }

    pub fn share_agent_voice(
        &self,
        room: String,
        users: Vec<(String, String)>,
        active: bool,
        ts: u64,
    ) {
        let core = self.clone();
        self.spawn(async move {
            let Ok(client) = core.client().await else {
                return;
            };
            let Ok(content) =
                Raw::new(&serde_json::json!({"room_id":room,"active":active,"ts":ts}))
            else {
                return;
            };
            let mut messages = BTreeMap::new();
            for (user, device) in users {
                let Ok(id) = UserId::parse(user) else {
                    continue;
                };
                if Some(id.as_ref()) == client.user_id() {
                    continue;
                }
                let device = DeviceIdOrAllDevices::DeviceId(device.into());
                messages
                    .entry(id)
                    .or_insert_with(BTreeMap::new)
                    .insert(device, content.clone().cast_unchecked());
            }
            if messages.is_empty() {
                return;
            }
            let request = Request::new_raw(EVENT.into(), TransactionId::new(), messages);
            if let Err(error) = client.send(request).await {
                tracing::warn!("Could not share dictation status: {error}");
            }
        });
    }
}

#[test]
fn accepts_only_agent_messages_in_the_current_room() {
    let raw = Raw::new(&serde_json::json!({"type":EVENT,"sender":"@me:x","content":{"room_id":"!r:x","active":true,"ts":7}})).unwrap().cast_unchecked();
    assert!(parse(&raw, "!r:x").unwrap().content.active);
    assert!(parse(&raw, "!other:x").is_none());
    let bad = Raw::new(&serde_json::json!({"type":EVENT,"sender":"@me:x","content":{"room_id":"!r:x","active":"false","ts":7}})).unwrap().cast_unchecked();
    assert!(parse(&bad, "!r:x").is_none());
}
