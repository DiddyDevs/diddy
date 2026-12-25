//! The rules on timelines the SDK built from what a mock homeserver sent.

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{Stream, StreamExt as _};
use matrix_sdk::Client;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::encryption::identities::UserIdentity;
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk::ruma::{RoomId, UserId, event_id, user_id};
use matrix_sdk::test_utils::mocks::{MatrixMockServer, encryption::PendingToDeviceMessages};
use matrix_sdk::test_utils::wiremock::matchers::path_regex;
use matrix_sdk::test_utils::wiremock::{Mock, MockGuard, ResponseTemplate};
use matrix_sdk_ui::timeline::{
    RoomExt as _, Timeline, TimelineEventFocusThreadMode, TimelineFocus,
};
use serde_json::{Value, json};

use super::*;
use crate::timeline::{NameCache, TimelineDiff};

const ROOM: &str = "!room:example.org";
/// When encryption was turned on in [`ROOM`].
const ENCRYPTED_SINCE: u64 = 2_000;

fn message(id: &str, sent_ms: u64) -> Value {
    json!({
        "type": "m.room.message",
        "event_id": id,
        "sender": "@alice:example.org",
        "origin_server_ts": sent_ms,
        "content": { "msgtype": "m.text", "body": id },
    })
}

/// Syncs [`ROOM`], which is encrypted, with `events` as its newest ones.
async fn sync_room(server: &MatrixMockServer, client: &Client, batch: &str, events: &[Value]) {
    let _guard = server
        .mock_sync()
        .ok_json(json!({
            "next_batch": batch,
            "rooms": { "join": { (ROOM): {
                "state": { "events": [{
                    "type": "m.room.encryption",
                    "state_key": "",
                    "event_id": "$encryption:example.org",
                    "sender": "@alice:example.org",
                    "origin_server_ts": ENCRYPTED_SINCE,
                    "content": { "algorithm": "m.megolm.v1.aes-sha2" },
                }] },
                "timeline": { "limited": true, "prev_batch": "older", "events": events },
            } } },
        }))
        .mount_as_scoped()
        .await;
    client.sync_once(SyncSettings::default()).await.unwrap();
}

/// Has the server answer with `body` whatever is asked of `path`. The mocks of
/// the SDK that take a body answer every GET, not only the one they are for.
async fn answer(server: &MatrixMockServer, path: &str, body: Value) {
    Mock::given(path_regex(path))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server.server())
        .await;
}

/// The event ID and the warning of each message `timeline` shows.
async fn shown(timeline: &Timeline, mut names: NameCache) -> Vec<(String, Option<TrustReason>)> {
    let items = names.map_items(timeline.items().await.iter()).await;
    (0..items.len())
        .filter_map(|ix| match &items[ix].kind {
            ItemKind::Event(event) => Some((
                event.event_id.clone()?,
                warning_at(&items, ix).map(|warning| warning.reason),
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_linked_message_from_before_encryption_gets_no_red_mark() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    // Claims to be from long ago, but stands among the newest messages.
    let backdated = message("$backdated:example.org", 500);
    sync_room(&server, &client, "1", std::slice::from_ref(&backdated)).await;
    let room = joined_room(&client);
    let main = Arc::new(room.timeline().await.unwrap());

    server
        .mock_room_event_context()
        .ok_json(json!({
            "start": "before",
            "end": "after",
            "events_before": [message("$older:example.org", 900)],
            "event": message("$linked:example.org", 1_000),
            "events_after": [message("$late:example.org", ENCRYPTED_SINCE + 1), backdated],
            "state": [],
        }))
        .mount()
        .await;
    let linked = room
        .timeline_builder()
        .with_focus(TimelineFocus::Event {
            target: event_id!("$linked:example.org").to_owned(),
            num_context_events: 10,
            thread_mode: TimelineEventFocusThreadMode::Automatic {
                hide_threaded_events: false,
            },
        })
        .build()
        .await
        .unwrap();

    let clear = Some(TrustReason::SentInClear);
    let maybe = Some(TrustReason::MaybeBeforeEncryption);
    assert_eq!(
        shown(&main, NameCache::new(room.clone())).await,
        [("$backdated:example.org".to_owned(), clear)]
    );
    assert_eq!(
        shown(&linked, NameCache::for_part(room, &main)).await,
        [
            ("$older:example.org".to_owned(), maybe),
            ("$linked:example.org".to_owned(), maybe),
            ("$late:example.org".to_owned(), clear),
            ("$backdated:example.org".to_owned(), clear),
        ]
    );
}

#[tokio::test]
async fn an_encrypted_reply_tells_the_age_of_the_replies_below_it() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    sync_room(
        &server,
        &client,
        "1",
        &[message("$newest:example.org", 5_000)],
    )
    .await;
    let room = joined_room(&client);
    let main = Arc::new(room.timeline().await.unwrap());

    let root = event_id!("$root:example.org");
    let reply = |id: &str, sent_ms| {
        let mut reply = message(id, sent_ms);
        reply["content"]["m.relates_to"] =
            json!({ "rel_type": "m.thread", "event_id": "$root:example.org" });
        reply
    };
    let mut encrypted = reply("$encrypted:example.org", 3_000);
    encrypted["type"] = json!("m.room.encrypted");
    encrypted["content"]["algorithm"] = json!("m.megolm.v1.aes-sha2");
    encrypted["content"]["ciphertext"] =
        json!("AwgAEnACgAkLmt6qF84IK++J7UDH2Za1YVchHyprqTqsg2yyOw");
    encrypted["content"]["session_id"] = json!("session");
    // The newest first.
    let replies = json!({ "chunk": [
        reply("$backdated:example.org", 1_600),
        encrypted,
        reply("$old:example.org", 1_500),
    ] });
    for (path, body) in [
        ("/rooms/.*/event/", message(root.as_str(), 1_000)),
        ("/rooms/.*/relations/", replies),
    ] {
        answer(&server, path, body).await;
    }
    let thread = room
        .timeline_builder()
        .with_focus(TimelineFocus::Thread {
            thread_id: root.to_owned(),
        })
        .build()
        .await
        .unwrap();
    thread.paginate_backwards(20).await.unwrap();

    let maybe = Some(TrustReason::MaybeBeforeEncryption);
    assert_eq!(
        shown(&thread, NameCache::for_part(room, &main)).await,
        [
            ("$root:example.org".to_owned(), maybe),
            ("$old:example.org".to_owned(), maybe),
            ("$encrypted:example.org".to_owned(), None),
            (
                "$backdated:example.org".to_owned(),
                Some(TrustReason::SentInClear)
            ),
        ]
    );
}

/// Bob reads what Alice writes in [`ROOM`], from any of her devices.
struct Talk {
    server: MatrixMockServer,
    bob: Client,
    to_device: Arc<Mutex<PendingToDeviceMessages>>,
    _traffic: MockGuard,
}

impl Talk {
    async fn new() -> Self {
        let server = MatrixMockServer::new().await;
        server.mock_crypto_endpoints_preset().await;
        let to_device = Arc::default();
        let traffic = server
            .capture_put_to_device_traffic(alice(), Arc::clone(&to_device))
            .await;
        let bob_id = user_id!("@bob:example.org");
        let members = [alice(), bob_id].map(|user| {
            json!({
                "type": "m.room.member",
                "state_key": user,
                "sender": user,
                "event_id": format!("$member-{}", user.localpart()),
                "room_id": ROOM,
                "origin_server_ts": 1,
                "content": { "membership": "join" },
            })
        });
        answer(&server, "/rooms/.*/members", json!({ "chunk": members })).await;
        let bob = server
            .client_builder_for_crypto_end_to_end(bob_id, "BOB".into())
            .build()
            .await;
        let encryption = bob.encryption();
        encryption.bootstrap_cross_signing(None).await.unwrap();
        sync_room(&server, &bob, "0", &[]).await;
        Self {
            server,
            bob,
            to_device,
            _traffic: traffic,
        }
    }

    /// Signs Alice in on a device, which nobody vouches for yet.
    async fn device_of_alice(&self, id: &str) -> Client {
        let device = self
            .server
            .client_builder_for_crypto_end_to_end(alice(), id.into())
            .build()
            .await;
        self.server
            .exchange_e2ee_identities(&device, &self.bob)
            .await;
        self.bob_asks_for_her_keys().await;
        sync_room(&self.server, &device, "0", &[]).await;
        device
    }

    /// Bob's client hears that something changed about Alice.
    async fn bob_asks_for_her_keys(&self) {
        let sync = self.server.mock_sync();
        sync.ok_and_run(&self.bob, |sync| {
            sync.add_change_device(alice());
        })
        .await;
    }

    /// Alice writes a message on `device`. Bob gets the key if it is a new one,
    /// and what is returned is the message as the server has it.
    async fn write(&self, device: &Client, id: &str) -> Value {
        let (event, mock) = self
            .server
            .mock_room_send()
            .ok_with_capture(EventId::parse(id).unwrap(), alice());
        let _guard = mock.mock_once().mount_as_scoped().await;
        let content = RoomMessageEventContent::text_plain(id);
        joined_room(device).send(content).await.unwrap();
        let keys = self
            .to_device
            .lock()
            .unwrap()
            .get_mut(self.bob.user_id().unwrap())
            .and_then(|devices| devices.remove(self.bob.device_id().unwrap()))
            .unwrap_or_default();
        for key in keys {
            let sync = self.server.mock_sync();
            sync.ok_and_run(&self.bob, |sync| {
                sync.add_to_device_event(key.deserialize_as().unwrap());
            })
            .await;
        }
        event.await.unwrap().deserialize_as_unchecked().unwrap()
    }

    async fn identity_of_alice(&self) -> UserIdentity {
        let identity = self.bob.encryption().get_user_identity(alice()).await;
        identity.unwrap().unwrap()
    }
}

fn alice() -> &'static UserId {
    user_id!("@alice:example.org")
}

fn joined_room(client: &Client) -> Room {
    client.get_room(<&RoomId>::try_from(ROOM).unwrap()).unwrap()
}

/// Follows `timeline`, which shows one message, the way the app does, and
/// returns once that message has the `mark`.
async fn until_mark(
    timeline: &Timeline,
    names: &mut NameCache,
    changes: &mut (impl Stream<Item = refresh::Changed> + Unpin),
    mark: Option<TrustReason>,
) {
    let (items, mut stream) = timeline.subscribe().await;
    let mut shown = names.map_items(items.iter()).await;
    let reached = async {
        loop {
            let now = (0..shown.len())
                .find(|ix| matches!(shown[*ix].kind, ItemKind::Event(_)))
                .map(|ix| warning_at(&shown, ix).map(|warning| warning.reason));
            if now == Some(mark) {
                return;
            }
            tokio::select! {
                _ = stream.next() => {
                    shown = names.map_items(timeline.items().await.iter()).await;
                }
                Some(changed) = changes.next() => {
                    for diff in names.refresh_marks(&timeline.items().await, &changed).await {
                        let TimelineDiff::Set { index, item } = diff else {
                            panic!("not a replacement: {diff:?}");
                        };
                        shown[index] = item;
                    }
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), reached)
        .await
        .unwrap_or_else(|_| panic!("the mark did not become {mark:?}"));
}

/// The SDK updates the messages it has in a room's own timeline, but not those
/// it only has around a linked message.
#[tokio::test]
async fn a_mark_goes_away_once_the_device_is_verified() {
    let talk = Talk::new().await;
    let device = talk.device_of_alice("ALICE").await;
    let old = talk.write(&device, "$old:example.org").await;
    let new = talk.write(&device, "$new:example.org").await;
    sync_room(&talk.server, &talk.bob, "1", &[new]).await;
    let room = joined_room(&talk.bob);
    let main = Arc::new(room.timeline().await.unwrap());
    let context = json!({ "event": old, "state": [] });
    answer(&talk.server, "/rooms/.*/context/", context).await;
    let linked = room
        .timeline_builder()
        .with_focus(TimelineFocus::Event {
            target: event_id!("$old:example.org").to_owned(),
            num_context_events: 0,
            thread_mode: TimelineEventFocusThreadMode::Automatic {
                hide_threaded_events: false,
            },
        })
        .build()
        .await
        .unwrap();
    let mut main_names = NameCache::new(room.clone());
    let mut linked_names = NameCache::for_part(room.clone(), &main);
    let mut main_changes = pin!(refresh::changes(&talk.bob).await);
    let mut linked_changes = pin!(refresh::changes(&talk.bob).await);
    let unsigned = Some(TrustReason::UnsignedDevice);
    until_mark(&main, &mut main_names, &mut main_changes, unsigned).await;
    until_mark(&linked, &mut linked_names, &mut linked_changes, unsigned).await;

    let encryption = device.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    talk.bob_asks_for_her_keys().await;
    until_mark(&main, &mut main_names, &mut main_changes, None).await;
    until_mark(&linked, &mut linked_names, &mut linked_changes, None).await;
}

#[tokio::test]
async fn a_mark_follows_an_identity_that_changes() {
    let talk = Talk::new().await;
    let phone = talk.device_of_alice("PHONE").await;
    let encryption = phone.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    talk.bob_asks_for_her_keys().await;
    talk.identity_of_alice().await.verify().await.unwrap();
    talk.bob_asks_for_her_keys().await;
    assert!(talk.identity_of_alice().await.is_verified());

    let stranger = talk.device_of_alice("STRANGER").await;
    let event = talk.write(&stranger, "$secret:example.org").await;
    sync_room(&talk.server, &talk.bob, "1", &[event]).await;
    let room = joined_room(&talk.bob);
    let timeline = room.timeline().await.unwrap();
    let mut names = NameCache::new(room.clone());
    let mut changes = pin!(refresh::changes(&talk.bob).await);
    let unsigned = Some(TrustReason::UnsignedDevice);
    until_mark(&timeline, &mut names, &mut changes, unsigned).await;

    // The new device replaces the identity Bob verified, and signs itself.
    let encryption = stranger.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    talk.bob_asks_for_her_keys().await;
    let replaced = Some(TrustReason::VerificationViolation);
    until_mark(&timeline, &mut names, &mut changes, replaced).await;

    // No device changes here, which is what the SDK updates its items for.
    let identity = talk.identity_of_alice().await;
    identity.withdraw_verification().await.unwrap();
    until_mark(&timeline, &mut names, &mut changes, None).await;
}
