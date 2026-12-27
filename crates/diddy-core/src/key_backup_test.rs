//! Room keys come from the backup one at a time, for the messages this device
//! could not read. That also has to work for messages it saw before the
//! session was recovered, while there was no backup to ask.

use std::collections::HashSet;
use std::time::Duration;

use matrix_sdk::Client;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::deserialized_responses::TimelineEventKind;
use matrix_sdk::encryption::{BackupDownloadStrategy, EncryptionSettings};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{EventId, RoomId, event_id, room_id};
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk::test_utils::wiremock::matchers::{method, path_regex};
use matrix_sdk::test_utils::wiremock::{Mock, Request, ResponseTemplate};
use matrix_sdk_base::crypto::olm::{ExportedRoomKey, InboundGroupSession};
use matrix_sdk_base::crypto::store::types::BackupDecryptionKey;
use matrix_sdk_base::crypto::vodozemac::megolm::{
    GroupSession, InboundGroupSession as Ratchet, SessionConfig,
};
use matrix_sdk_ui::timeline::RoomExt as _;
use serde_json::{Value, json};

use crate::encryption::encryption_settings;
use crate::encryption_service::with_backed_up_keys;
#[cfg(not(target_family = "wasm"))]
use crate::key_export::download_backed_up_keys;
use crate::quotes::{self, Loaded};

// The secret storage of matrix-sdk's own recovery tests: the passphrase, the
// backup key it holds and that key's public half.
const PASSPHRASE: &str = "mypassphrase";
const KEY_ID: &str = "yJWwBm2Ts8jHygTBslKpABFyykavhhfA";
const BACKUP_KEY: &str = "IeJv45zHC4AamrFtCi3MedkLMBZYXjPbKUnv53Iqzho";
const BACKUP_PUBLIC_KEY: &str = "hdx5rSn94rBuvJI5cwnhKAVmFyZgfJjk7vwEBD6mIHc";
const SENDER_KEY: &str = "Xjuu9d2KjHLGIHpCOCHS7hONQahapiwI1MhVmlPlCFM";

/// A message this device has no key for, and that key as the backup holds it.
struct Locked {
    event: Value,
    session: String,
    backed_up: Value,
}

async fn locked(room: &RoomId, id: &EventId) -> Locked {
    locked_together(room, &[id]).await.remove(0)
}

/// Messages of one session, so with the same key.
async fn locked_together(room: &RoomId, ids: &[&EventId]) -> Vec<Locked> {
    let mut group = GroupSession::new(SessionConfig::version_1());
    let ratchet = Ratchet::new(&group.session_key(), SessionConfig::version_1())
        .export_at(0)
        .unwrap();
    let key: ExportedRoomKey = serde_json::from_value(json!({
        "algorithm": "m.megolm.v1.aes-sha2",
        "room_id": room,
        "sender_key": SENDER_KEY,
        "session_id": group.session_id(),
        "session_key": ratchet.to_base64(),
        "sender_claimed_keys": {},
        "forwarding_curve25519_key_chain": [],
    }))
    .unwrap();
    let backed_up = BackupDecryptionKey::from_base64(BACKUP_KEY)
        .unwrap()
        .megolm_v1_public_key()
        .encrypt(InboundGroupSession::from_export(&key).unwrap())
        .await
        .unwrap();
    let payload = json!({
        "type": "m.room.message",
        "room_id": room,
        "content": { "msgtype": "m.text", "body": "old news" },
    });
    let backed_up = serde_json::to_value(backed_up).unwrap();
    ids.iter()
        .map(|id| Locked {
            event: json!({
                "type": "m.room.encrypted",
                "event_id": id,
                "sender": "@bob:example.org",
                "origin_server_ts": 1,
                "content": {
                    "algorithm": "m.megolm.v1.aes-sha2",
                    "ciphertext": group.encrypt(payload.to_string()).to_base64(),
                    "sender_key": SENDER_KEY,
                    "device_id": "BOB",
                    "session_id": group.session_id(),
                },
            }),
            session: group.session_id(),
            backed_up: backed_up.clone(),
        })
        .collect()
}

async fn get(server: &MatrixMockServer, path: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path_regex(path))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server.server())
        .await;
}

/// What the server holds for an account with recovery and a key backup.
async fn set_up_recovery(server: &MatrixMockServer, keys: &[&Locked]) {
    get(
        server,
        r"/account_data/m\.secret_storage\.default_key$",
        json!({ "key": KEY_ID }),
    )
    .await;
    get(
        server,
        r"/account_data/m\.secret_storage\.key\.",
        json!({
            "algorithm": "m.secret_storage.v1.aes-hmac-sha2",
            "iv": "1Sl4os6UhNRkVQcT6ArQ0g",
            "mac": "UCZlTzqVT7mNvLkwlcCJmuq9nA27oxqpXGdLr9SxD/Y",
            "passphrase": {
                "algorithm": "m.pbkdf2",
                "iterations": 1,
                "salt": "ooLiz7Kz0TeWH2eYcyjP2fCegEB7PH5B",
            },
        }),
    )
    .await;
    get(
        server,
        r"/account_data/m\.megolm_backup\.v1$",
        json!({ "encrypted": { (KEY_ID): {
            "ciphertext": "c39B25f6GSvW7gCUZI1OC0V821Ht2WUfxPWB43rvFSsubouHf16ImqLrwQ",
            "iv": "hpyoGAElX8YRuigbqa7tfA",
            "mac": "nE/RCVmFQxu+KuqxmYDDzIxf2JUlxz2oTpoJTj5pUxM",
        } } }),
    )
    .await;
    get(
        server,
        r"/room_keys/version$",
        json!({
            "algorithm": "m.megolm_backup.v1.curve25519-aes-sha2",
            "auth_data": { "public_key": BACKUP_PUBLIC_KEY, "signatures": {} },
            "count": keys.len(),
            "etag": "1",
            "version": "6",
        }),
    )
    .await;
    Mock::given(method("POST"))
        .and(path_regex(r"/keys/query$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "device_keys": {} })))
        .mount(server.server())
        .await;
    // The account keeps no cross-signing keys there.
    Mock::given(method("GET"))
        .and(path_regex(r"/account_data/m\.cross_signing\."))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "errcode": "M_NOT_FOUND",
            "error": "Account data not found",
        })))
        .mount(server.server())
        .await;
    let keys: Vec<(String, Value)> = keys
        .iter()
        .map(|key| {
            let session = key.session.replace('/', "%2F").replace('+', "%2B");
            (session, key.backed_up.clone())
        })
        .collect();
    Mock::given(method("GET"))
        .and(path_regex(r"/room_keys/keys/[^/]+/[^/]+$"))
        .respond_with(move |request: &Request| {
            let asked = request.url.path().rsplit('/').next().unwrap_or_default();
            let asked = asked.replace('+', "%2B");
            match keys.iter().find(|(session, _)| *session == asked) {
                Some((_, key)) => ResponseTemplate::new(200).set_body_json(key),
                None => ResponseTemplate::new(404),
            }
        })
        .mount(server.server())
        .await;
}

async fn sync(
    server: &MatrixMockServer,
    client: &Client,
    batch: &str,
    rooms: &[(&RoomId, &Value)],
) {
    let join: serde_json::Map<String, Value> = rooms
        .iter()
        .map(|(room, event)| {
            let timeline = json!({ "limited": true, "prev_batch": "older", "events": [event] });
            (room.to_string(), json!({ "timeline": timeline }))
        })
        .collect();
    let _guard = server
        .mock_sync()
        .ok_json(json!({ "next_batch": batch, "rooms": { "join": join } }))
        .mount_as_scoped()
        .await;
    client.sync_once(SyncSettings::default()).await.unwrap();
}

async fn readable(client: &Client, room: &RoomId, id: &EventId) -> bool {
    let (cache, _drop_handles) = client.event_cache().unwrap().room(room).await.unwrap();
    let event = cache.find_event(id).await.unwrap().expect("a cached event");
    matches!(event.kind, TimelineEventKind::Decrypted(_))
}

async fn until_readable(client: &Client, room: &RoomId, id: &EventId) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !readable(client, room, id).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the message stayed locked");
}

/// The paths asked for below `/room_keys/keys`.
async fn key_requests(server: &MatrixMockServer) -> Vec<String> {
    let requests = server.server().received_requests().await.unwrap();
    requests
        .iter()
        .filter(|request| request.method.as_str() == "GET")
        .map(|request| request.url.path().to_owned())
        .filter(|path| path.contains("/room_keys/keys"))
        .collect()
}

#[tokio::test]
async fn messages_seen_before_recovery_get_their_keys_after_it() {
    let shown = room_id!("!shown:example.org");
    let stored = room_id!("!stored:example.org");
    let shown_id = event_id!("$shown");
    let stored_id = event_id!("$stored");

    let server = MatrixMockServer::new().await;
    let client = server
        .client_builder()
        .on_builder(|builder| builder.with_encryption_settings(encryption_settings()))
        .build()
        .await;
    client
        .encryption()
        .wait_for_e2ee_initialization_tasks()
        .await;

    let in_memory = locked(shown, shown_id).await;
    let on_disk = locked(stored, stored_id).await;
    let quoted = locked(shown, event_id!("$quoted")).await;
    set_up_recovery(&server, &[&in_memory, &on_disk, &quoted]).await;
    get(&server, r"/event/[^/]+$", quoted.event.clone()).await;
    server
        .mock_room_messages()
        .ok(Default::default())
        .mount()
        .await;

    sync(
        &server,
        &client,
        "1",
        &[(shown, &in_memory.event), (stored, &on_disk.event)],
    )
    .await;
    // A gap after it: `stored` now keeps the locked message only in the store.
    let newer = json!({
        "type": "m.room.message",
        "event_id": "$newer",
        "sender": "@bob:example.org",
        "origin_server_ts": 2,
        "content": { "msgtype": "m.text", "body": "newer" },
    });
    sync(&server, &client, "2", &[(stored, &newer)]).await;

    // Longer than the SDK waits before it asks for a key.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!readable(&client, shown, shown_id).await);
    assert_eq!(key_requests(&server).await, Vec::<String>::new());

    client
        .encryption()
        .secret_storage()
        .open_secret_store(PASSPHRASE)
        .await
        .unwrap()
        .import_secrets()
        .await
        .unwrap();

    // The message that is loaded needs nothing else.
    until_readable(&client, shown, shown_id).await;

    // The other one is asked for once its room is opened and scrolled back.
    assert!(!readable(&client, stored, stored_id).await);
    let room = client.get_room(stored).unwrap();
    let timeline = room.timeline().await.unwrap();
    for _ in 0..3 {
        timeline.paginate_backwards(20).await.unwrap();
    }
    until_readable(&client, stored, stored_id).await;

    // A quoted message is read once, so its key has to be there by then.
    let room = client.get_room(shown).unwrap();
    let Loaded::Ready(quote) = quotes::load(&room, event_id!("$quoted")).await else {
        panic!("the quoted message was not loaded");
    };
    let text = quote
        .event
        .content
        .as_message()
        .map(|message| message.body());
    assert_eq!(text, Some("old news"));

    // Key by key, never the whole backup. The quote's may be asked for twice.
    let requests = key_requests(&server).await;
    assert!((3..=4).contains(&requests.len()), "{requests:?}");
    assert!(
        requests
            .iter()
            .all(|path| !path.ends_with("/room_keys/keys")),
        "{requests:?}"
    );
}

#[tokio::test]
async fn a_page_of_locked_messages_asks_once_for_each_key() {
    let room = room_id!("!page:example.org");
    let server = MatrixMockServer::new().await;
    // Without the SDK's own requests, which are none of the page's.
    let settings = EncryptionSettings {
        backup_download_strategy: BackupDownloadStrategy::Manual,
        ..encryption_settings()
    };
    let client = server
        .client_builder()
        .on_builder(|builder| builder.with_encryption_settings(settings))
        .build()
        .await;
    client
        .encryption()
        .wait_for_e2ee_initialization_tasks()
        .await;

    let same = locked_together(room, &[event_id!("$one"), event_id!("$two")]).await;
    let other = locked(room, event_id!("$other")).await;
    let lost = locked(room, event_id!("$lost")).await;
    set_up_recovery(&server, &[&same[0], &other]).await;
    let newer = json!({
        "type": "m.room.message",
        "event_id": "$newer",
        "sender": "@bob:example.org",
        "origin_server_ts": 2,
        "content": { "msgtype": "m.text", "body": "newer" },
    });
    sync(&server, &client, "1", &[(room, &newer)]).await;
    client
        .encryption()
        .secret_storage()
        .open_secret_store(PASSPHRASE)
        .await
        .unwrap()
        .import_secrets()
        .await
        .unwrap();

    let room = client.get_room(room).unwrap();
    let mut page = Vec::new();
    for message in [&lost, &same[0], &other, &same[1]] {
        let raw = Raw::new(&message.event).unwrap().cast_unchecked();
        page.push(room.decrypt_event(&raw, None).await.unwrap());
    }
    assert!(page.iter().all(|event| event.kind.is_utd()));
    assert_eq!(key_requests(&server).await, Vec::<String>::new());

    // The second time stands for the next page, with the same sessions.
    let mut asked = HashSet::new();
    for _ in 0..2 {
        let read = with_backed_up_keys(&room, page.clone(), &mut asked).await;
        let read: Vec<(String, bool)> = read
            .iter()
            .map(|event| (event.event_id().unwrap().to_string(), event.kind.is_utd()))
            .collect();
        let expected = [
            ("$lost", true),
            ("$one", false),
            ("$other", false),
            ("$two", false),
        ];
        assert_eq!(read, expected.map(|(id, locked)| (id.to_owned(), locked)));
    }
    let requests = key_requests(&server).await;
    assert_eq!(requests.len(), 3, "{requests:?}");
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn an_export_first_fetches_the_keys_nobody_asked_for() {
    let room = room_id!("!unread:example.org");
    let server = MatrixMockServer::new().await;
    let client = server
        .client_builder()
        .on_builder(|builder| builder.with_encryption_settings(encryption_settings()))
        .build()
        .await;
    client
        .encryption()
        .wait_for_e2ee_initialization_tasks()
        .await;

    let unread = locked(room, event_id!("$unread")).await;
    set_up_recovery(&server, &[&unread]).await;
    let sessions = json!({ (unread.session.as_str()): unread.backed_up.clone() });
    get(
        &server,
        r"/room_keys/keys/[^/]+$",
        json!({ "sessions": sessions }),
    )
    .await;
    // The room is known, its locked message is not.
    let newer = json!({
        "type": "m.room.message",
        "event_id": "$newer",
        "sender": "@bob:example.org",
        "origin_server_ts": 2,
        "content": { "msgtype": "m.text", "body": "newer" },
    });
    sync(&server, &client, "1", &[(room, &newer)]).await;
    client
        .encryption()
        .secret_storage()
        .open_secret_store(PASSPHRASE)
        .await
        .unwrap()
        .import_secrets()
        .await
        .unwrap();
    assert_eq!(key_requests(&server).await, Vec::<String>::new());

    download_backed_up_keys(&client).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let exported = std::sync::Mutex::new(Vec::new());
    client
        .encryption()
        .export_room_keys(dir.path().join("keys.txt"), "password", |session| {
            exported
                .lock()
                .unwrap()
                .push(session.session_id().to_owned());
            true
        })
        .await
        .unwrap();
    assert_eq!(*exported.lock().unwrap(), [unread.session]);
}
