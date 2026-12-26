//! The pinned messages of the open room, see [`crate::pins`].

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::Result;
use matrix_sdk::Room;
use matrix_sdk::ruma::OwnedEventId;
use matrix_sdk::ruma::events::room::pinned_events::{
    RoomPinnedEventsEventContent, SyncRoomPinnedEventsEvent,
};
use tokio::sync::Notify;
use tracing::warn;

use super::{Core, CoreEvent};
use crate::message_actions::pins_after_change;
use crate::pins::Pins;

#[derive(Default)]
pub(super) struct RoomPins {
    state: Mutex<Pins>,
    /// Held while we change them: every change starts from the pins the one
    /// before left on the server.
    changing: tokio::sync::Mutex<()>,
}

impl RoomPins {
    fn lock(&self) -> MutexGuard<'_, Pins> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn pin_ids(ids: Vec<OwnedEventId>) -> Vec<String> {
    ids.into_iter().map(|id| id.to_string()).collect()
}

fn local_pins(room: &Room) -> Option<Vec<String>> {
    room.pinned_event_ids().map(pin_ids)
}

impl Core {
    /// Sends the pinned messages of an open room as [`CoreEvent::Pins`]: what
    /// the local state knows, or the server if that knows nothing, then every
    /// change.
    pub(super) async fn forward_pins(self, room: Room, pins: Arc<RoomPins>) {
        // Before the first look, or a change in between is lost. The SDK's
        // stream of the pins repeats them with everything that changes in the
        // room, so those from before our own change would look like news.
        let changed = Arc::new(Notify::new());
        let client = room.client();
        let handler = client.add_room_event_handler(room.room_id(), {
            let changed = changed.clone();
            move |_: SyncRoomPinnedEventsEvent| {
                changed.notify_one();
                std::future::ready(())
            }
        });
        let _listening = client.event_handler_drop_guard(handler);
        let known = self.tell_pins(&room, &pins, |pins| pins.opened(local_pins(&room)));
        let ask = async {
            if known {
                return;
            }
            let asked = pins.lock().asked();
            match room.load_pinned_events().await {
                Ok(ids) => {
                    let ids = pin_ids(ids.unwrap_or_default());
                    self.tell_pins(&room, &pins, |pins| pins.answered(asked, ids));
                }
                Err(err) => warn!("loading the pinned messages failed: {err:#}"),
            }
        };
        let follow = async {
            loop {
                changed.notified().await;
                self.tell_pins(&room, &pins, |pins| pins.synced(local_pins(&room)));
            }
        };
        futures_util::join!(ask, follow);
    }

    /// Pins or unpins a message. The pins are read from the server, not from
    /// the local state: that only learns of our own change with the next sync,
    /// so a second change before that sync would undo the first.
    pub(super) async fn change_pins(
        &self,
        room: &Room,
        pins: &RoomPins,
        event_id: &OwnedEventId,
        pin: bool,
    ) -> Result<()> {
        let _changing = pins.changing.lock().await;
        let asked = pins.lock().asked();
        let current = room.load_pinned_events().await;
        let current = current.map_err(crate::tasks::error)?.unwrap_or_default();
        let pinned = match pins_after_change(&current, event_id, pin) {
            Some(next) => {
                room.send_state_event(RoomPinnedEventsEventContent::new(next.clone()))
                    .await
                    .map_err(crate::tasks::error)?;
                next
            }
            None => current,
        };
        self.tell_pins(room, pins, |pins| pins.answered(asked, pin_ids(pinned)));
        Ok(())
    }

    /// Changes what is known of the room's pins and tells the UI if `change`
    /// says so; returns what that said. Told under the lock, so the UI hears
    /// of the newest last.
    fn tell_pins(
        &self,
        room: &Room,
        pins: &RoomPins,
        change: impl FnOnce(&mut Pins) -> bool,
    ) -> bool {
        let mut state = pins.lock();
        let tell = change(&mut state);
        if tell && let Some(ids) = state.shown() {
            self.emit(CoreEvent::Pins {
                room_id: room.room_id().to_string(),
                ids: ids.to_vec(),
            });
        }
        tell
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::Client;
    use matrix_sdk::config::SyncSettings;
    use matrix_sdk::ruma::events::StateEventType;
    use matrix_sdk::ruma::owned_event_id;
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use serde_json::{Value, json};

    use super::*;

    const ROOM: &str = "!room:example.org";

    /// Syncs [`ROOM`] with `event` as its newest one.
    async fn sync(server: &MatrixMockServer, client: &Client, batch: &str, mut event: Value) {
        event["event_id"] = format!("${batch}:example.org").into();
        event["sender"] = "@alice:example.org".into();
        event["origin_server_ts"] = 1.into();
        let state: Vec<_> = event.get("state_key").map(|_| &event).into_iter().collect();
        let _guard = server
            .mock_sync()
            .ok_json(json!({
                "next_batch": batch,
                "rooms": { "join": { (ROOM): {
                    "state": { "events": state },
                    "timeline": { "limited": false, "events": [event] },
                } } },
            }))
            .mount_as_scoped()
            .await;
        client.sync_once(SyncSettings::default()).await.unwrap();
    }

    fn pinned(ids: &[&str]) -> Value {
        json!({ "type": "m.room.pinned_events", "state_key": "", "content": { "pinned": ids } })
    }

    fn message() -> Value {
        json!({ "type": "m.room.message", "content": { "msgtype": "m.text", "body": "hi" } })
    }

    async fn next_pins(events: &async_channel::Receiver<CoreEvent>) -> Vec<String> {
        let next = async {
            loop {
                if let CoreEvent::Pins { ids, .. } = events.recv().await.unwrap() {
                    return ids;
                }
            }
        };
        let next = crate::tasks::time::timeout(std::time::Duration::from_secs(30), next).await;
        next.expect("nothing was said about the pins")
    }

    #[tokio::test]
    async fn pins_of_others_and_our_own_are_told_as_they_change() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = Core::new(crate::AppPaths::in_dir(dir.path())).unwrap();
        sync(&server, &client, "1", message()).await;
        let room = client.get_room(ROOM.try_into().unwrap()).unwrap();
        let on_server = |ids: Value| {
            server
                .mock_get_room_state_event(&StateEventType::RoomPinnedEvents, "")
                .ok_json(json!({ "pinned": ids }))
        };

        // Nothing is known here: the server says that nothing is pinned.
        let none = on_server(json!([])).mount_as_scoped().await;
        let pins = Arc::new(RoomPins::default());
        let watching = tokio::spawn(core.clone().forward_pins(room.clone(), pins.clone()));
        assert!(next_pins(&events).await.is_empty());
        drop(none);

        sync(&server, &client, "2", pinned(&["$theirs"])).await;
        assert_eq!(next_pins(&events).await, ["$theirs"]);

        let _theirs = on_server(json!(["$theirs"])).mount_as_scoped().await;
        server
            .mock_set_room_pinned_events()
            .ok(owned_event_id!("$pins:example.org"))
            .mount()
            .await;
        core.change_pins(&room, &pins, &owned_event_id!("$ours"), true)
            .await
            .unwrap();
        assert_eq!(next_pins(&events).await, ["$theirs", "$ours"]);

        // The local state still has the pins from before that. A message is no
        // news about them, but someone who takes our pin away is.
        sync(&server, &client, "3", message()).await;
        sync(&server, &client, "4", pinned(&["$theirs"])).await;
        assert_eq!(next_pins(&events).await, ["$theirs"]);
        assert!(events.is_empty());
        watching.abort();
    }
}
