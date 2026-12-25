//! The room keys of a backup arrive all at once, thousands of them. The SDK has
//! to look them up room by room (vendor/matrix-sdk-patched): key by key, the
//! first sign-in took minutes until old messages were readable.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use futures_util::StreamExt;
use matrix_sdk::deserialized_responses::TimelineEventKind;
use matrix_sdk::event_cache::RedecryptorReport;
use matrix_sdk::ruma::events::AnySyncTimelineEvent;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{OwnedRoomId, room_id};
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk_base::crypto::olm::ExportedRoomKey;
use matrix_sdk_base::crypto::vodozemac::megolm::{
    GroupSession, InboundGroupSession, SessionConfig,
};
use matrix_sdk_test::JoinedRoomBuilder;
use serde_json::json;

/// More than the SDK looks up one by one.
const SESSIONS_PER_ROOM: usize = 20;
const KEY: &str = "Xjuu9d2KjHLGIHpCOCHS7hONQahapiwI1MhVmlPlCFM";

/// A message nobody has the key for yet, and that key as an export holds it.
fn locked_message(
    room: &OwnedRoomId,
    number: usize,
) -> (Raw<AnySyncTimelineEvent>, ExportedRoomKey) {
    let mut group = GroupSession::new(SessionConfig::version_1());
    let mut inbound = InboundGroupSession::new(&group.session_key(), SessionConfig::version_1());
    let key = serde_json::from_value(json!({
        "algorithm": "m.megolm.v1.aes-sha2",
        "room_id": room,
        "sender_key": KEY,
        "session_id": group.session_id(),
        "session_key": inbound.export_at(0).unwrap().to_base64(),
        "sender_claimed_keys": {},
        "forwarding_curve25519_key_chain": [],
    }))
    .unwrap();
    let payload = json!({
        "type": "m.room.message",
        "room_id": room,
        "content": { "msgtype": "m.text", "body": "old news" },
    });
    let event = json!({
        "type": "m.room.encrypted",
        "event_id": format!("${number}"),
        "sender": "@bob:example.org",
        "origin_server_ts": number,
        "content": {
            "algorithm": "m.megolm.v1.aes-sha2",
            "ciphertext": group.encrypt(payload.to_string()).to_base64(),
            "sender_key": KEY,
            "device_id": "BOB",
            "session_id": group.session_id(),
        },
    });
    (Raw::new(&event).unwrap().cast_unchecked(), key)
}

#[tokio::test]
async fn keys_that_arrive_together_are_looked_up_once_per_room() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let rooms = [
        room_id!("!a:example.org").to_owned(),
        room_id!("!b:example.org").to_owned(),
    ];

    let mut keys = Vec::new();
    for (r, room) in rooms.iter().enumerate() {
        let mut timeline = JoinedRoomBuilder::new(room);
        for n in 0..SESSIONS_PER_ROOM {
            let (event, key) = locked_message(room, r * SESSIONS_PER_ROOM + n);
            timeline = timeline.add_timeline_event(event);
            keys.push(key);
        }
        server.sync_room(&client, timeline).await;
    }

    let event_cache = client.event_cache().unwrap();
    let mut reports = event_cache.subscribe_to_decryption_reports();

    let dir = tempfile::tempdir().unwrap();
    let export = dir.path().join("keys.txt");
    let armored = matrix_sdk_base::crypto::encrypt_room_key_export(&keys, "password", 1).unwrap();
    std::fs::write(&export, armored).unwrap();
    client
        .encryption()
        .import_room_keys(export, "password")
        .await
        .unwrap();

    let mut decrypted = BTreeSet::new();
    let mut reports_per_room = BTreeMap::<OwnedRoomId, usize>::new();
    let all_decrypted = async {
        while decrypted.len() < keys.len() {
            if let Some(Ok(RedecryptorReport::ResolvedUtds { room_id, events })) =
                reports.next().await
            {
                *reports_per_room.entry(room_id).or_default() += 1;
                decrypted.extend(events);
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), all_decrypted)
        .await
        .expect("not every message was decrypted");

    // One report for every lookup that found something.
    assert_eq!(
        reports_per_room,
        rooms
            .iter()
            .map(|room| (room.clone(), 1))
            .collect::<BTreeMap<_, _>>()
    );

    for room in &rooms {
        let (cache, _drop_handles) = event_cache.room(room).await.unwrap();
        let (events, _) = cache.subscribe().await.unwrap();
        assert_eq!(events.len(), SESSIONS_PER_ROOM);
        assert!(
            events
                .iter()
                .all(|event| matches!(event.kind, TimelineEventKind::Decrypted(_)))
        );
    }
}
