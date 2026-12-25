//! The rules on timelines the SDK built from what a mock homeserver sent.

use std::sync::Arc;

use matrix_sdk::Client;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::ruma::{RoomId, event_id};
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk::test_utils::wiremock::matchers::path_regex;
use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};
use matrix_sdk_ui::timeline::{
    RoomExt as _, Timeline, TimelineEventFocusThreadMode, TimelineFocus,
};
use serde_json::{Value, json};

use super::*;
use crate::timeline::NameCache;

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
    let room = client.get_room(<&RoomId>::try_from(ROOM).unwrap()).unwrap();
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
    let room = client.get_room(<&RoomId>::try_from(ROOM).unwrap()).unwrap();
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
        Mock::given(path_regex(path))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server.server())
            .await;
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
