//! The rules on timelines the SDK built from what a mock homeserver sent.

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{Stream, StreamExt as _};
use matrix_sdk::Client;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::encryption::identities::UserIdentity;
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, RoomId, UserId, event_id, user_id};
use matrix_sdk::test_utils::mocks::{MatrixMockServer, encryption::PendingToDeviceMessages};
use matrix_sdk::test_utils::wiremock::matchers::path_regex;
use matrix_sdk::test_utils::wiremock::{Mock, MockGuard, MockServer, ResponseTemplate};
use matrix_sdk_ui::timeline::{
    RoomExt as _, Timeline, TimelineEventFocusThreadMode, TimelineFocus,
};
use serde_json::{Value, json};

use super::*;
use crate::message_actions::ReplyState;
use crate::notifications::Notifications;
use crate::timeline::{NameCache, TimelineDiff};
use crate::{CoreEvent, quotes};

pub(crate) const ROOM: &str = "!room:example.org";
/// When encryption was turned on in [`ROOM`].
pub(crate) const ENCRYPTED_SINCE: u64 = 2_000;

pub(crate) fn message(id: &str, sent_ms: u64) -> Value {
    json!({
        "type": "m.room.message",
        "event_id": id,
        "sender": "@alice:example.org",
        "origin_server_ts": sent_ms,
        "content": { "msgtype": "m.text", "body": id },
    })
}

/// Syncs [`ROOM`], which is encrypted, with `events` as its newest ones.
pub(crate) async fn sync_room(
    server: &MatrixMockServer,
    client: &Client,
    batch: &str,
    events: &[Value],
) {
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
pub(crate) async fn answer(server: &MatrixMockServer, path: &str, body: Value) {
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
pub(crate) struct Talk {
    pub(crate) server: MatrixMockServer,
    pub(crate) bob: Client,
    to_device: Arc<Mutex<PendingToDeviceMessages>>,
    _traffic: MockGuard,
}

impl Talk {
    pub(crate) async fn new() -> Self {
        // A server of its own. The shared ones are used again, and a late request of
        // the test before, with a token this one does not know, breaks the mock.
        let server = MatrixMockServer::from_server(MockServer::builder().start().await);
        server.mock_crypto_endpoints_preset().await;
        let to_device = Arc::default();
        let traffic = server
            .capture_put_to_device_traffic(Arc::clone(&to_device))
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
    pub(crate) async fn device_of_alice(&self, id: &str) -> Client {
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
    pub(crate) async fn bob_asks_for_her_keys(&self) {
        let sync = self.server.mock_sync();
        sync.ok_and_run(&self.bob, |sync| {
            sync.add_change_device(alice());
        })
        .await;
    }

    /// Alice writes a message on `device`. Bob gets the key if it is a new one,
    /// and what is returned is the message as the server has it.
    pub(crate) async fn write(&self, device: &Client, id: &str) -> Value {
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

pub(crate) fn joined_room(client: &Client) -> Room {
    client.get_room(<&RoomId>::try_from(ROOM).unwrap()).unwrap()
}

/// Applies `diffs`, which only replace items.
fn replace(shown: &mut [TimelineItem], diffs: Vec<TimelineDiff>) {
    for diff in diffs {
        let TimelineDiff::Set { index, item } = diff else {
            panic!("not a replacement: {diff:?}");
        };
        shown[index] = item;
    }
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
                    let items = timeline.items().await;
                    replace(&mut shown, names.refresh_marks(&items, &changed).await);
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

/// The marks of the messages quoted in `items`, from the oldest reply to the
/// newest; `None` for a quote that is not there yet.
fn quote_marks(items: &[TimelineItem]) -> Vec<Option<Option<TrustReason>>> {
    items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Event(event) => event.relations.in_reply_to.as_ref(),
            _ => None,
        })
        .map(|reply| match &reply.state {
            ReplyState::Ready { trust, .. } => Some(trust.map(|warning| warning.reason)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_quote_has_the_mark_of_its_original() {
    let talk = Talk::new().await;
    let device = talk.device_of_alice("ALICE").await;
    let secret = talk.write(&device, "$secret:example.org").await;
    // The room's newest messages quote what only the server has.
    let originals = [
        secret,
        message("$invented:example.org", ENCRYPTED_SINCE + 1),
        message("$old:example.org", 1_000),
    ];
    let mut replies = Vec::new();
    for original in originals {
        let id = original["event_id"].as_str().unwrap().to_owned();
        let path = format!("/rooms/.*/event/.*{}", &id[1..]);
        answer(&talk.server, &path, original).await;
        let mut reply = message(&format!("$reply-to-{}", &id[1..]), 5_000);
        reply["content"]["m.relates_to"] = json!({ "m.in_reply_to": { "event_id": id } });
        replies.push(reply);
    }
    sync_room(&talk.server, &talk.bob, "1", &replies).await;
    let room = joined_room(&talk.bob);
    let timeline = room.timeline().await.unwrap();
    let mut names = NameCache::new(room.clone());
    let mut changes = pin!(refresh::changes(&talk.bob).await);

    let items = timeline.items().await;
    let mut shown = names.map_items(items.iter()).await;
    assert_eq!(quote_marks(&shown), [None, None, None]);
    // What `Core::load_originals` does.
    let (wanted, originals) = names.take_wanted_originals();
    assert_eq!(wanted.len(), 3);
    for (_, id) in wanted {
        let original = quotes::load(&room, &id).await;
        originals.add(id.clone(), original);
        replace(&mut shown, names.show_original(&items, &id).await);
    }
    let clear = Some(TrustReason::SentInClear);
    let maybe = Some(TrustReason::MaybeBeforeEncryption);
    assert_eq!(
        quote_marks(&shown),
        [
            Some(Some(TrustReason::UnsignedDevice)),
            Some(clear),
            Some(maybe)
        ]
    );

    // Its mark follows a verification too.
    let encryption = device.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    talk.bob_asks_for_her_keys().await;
    while quote_marks(&shown)[0] != Some(None) {
        let changed = tokio::time::timeout(Duration::from_secs(20), changes.next()).await;
        let changed = changed.expect("the mark did not go away").unwrap();
        replace(&mut shown, names.refresh_marks(&items, &changed).await);
    }
    // Opened again, the room has all it needs.
    let mut again = NameCache::new(room).with_originals(originals);
    let shown = again.map_items(items.iter()).await;
    assert_eq!(quote_marks(&shown), [Some(None), Some(clear), Some(maybe)]);
    assert!(again.take_wanted_originals().0.is_empty());
}

/// The SDK empties the quotes of deleted messages only if it has their words.
#[tokio::test]
async fn a_quote_is_emptied_when_its_original_is_deleted() {
    let talk = Talk::new().await;
    let original = message("$spam:example.org", ENCRYPTED_SINCE + 1);
    answer(&talk.server, "/rooms/.*/event/.*spam", original).await;
    let mut reply = message("$reply:example.org", 5_000);
    let quoted = json!({ "m.in_reply_to": { "event_id": "$spam:example.org" } });
    reply["content"]["m.relates_to"] = quoted;
    sync_room(&talk.server, &talk.bob, "1", &[reply]).await;
    let room = joined_room(&talk.bob);
    let timeline = room.timeline().await.unwrap();
    let mut names = NameCache::new(room.clone());
    let items = timeline.items().await;
    let mut shown = names.map_items(items.iter()).await;
    let mut deleted = names.deleted_originals();
    let (wanted, originals) = names.take_wanted_originals();
    let id = wanted[0].1.clone();
    let original = quotes::load(&room, &id).await;
    originals.add(id.clone(), original.clone());
    replace(&mut shown, names.show_original(&items, &id).await);
    assert!(quote_marks(&shown)[0].is_some());

    let redaction = json!({
        "type": "m.room.redaction",
        "event_id": "$redaction:example.org",
        "sender": "@alice:example.org",
        "origin_server_ts": 6_000,
        "redacts": id,
        "content": { "redacts": id },
    });
    sync_room(&talk.server, &talk.bob, "2", &[redaction]).await;
    let told = tokio::time::timeout(Duration::from_secs(20), deleted.recv()).await;
    assert_eq!(told.expect("nobody heard of the deletion").unwrap(), id);
    replace(&mut shown, names.show_original(&items, &id).await);
    assert_eq!(quote_marks(&shown), [None]);
    // A load that was under way does not bring the words back.
    originals.add(id.clone(), original);
    assert!(originals.get(&id).unwrap().is_none());
}

/// The connection was gone when the room was opened: the quote comes once it is back.
#[tokio::test]
async fn a_quote_that_failed_to_load_is_asked_for_again() {
    let talk = Talk::new().await;
    let mut replies = Vec::new();
    for id in ["later", "gone"] {
        let mut reply = message(&format!("$reply-to-{id}:example.org"), 5_000);
        let original = json!({ "event_id": format!("${id}:example.org") });
        reply["content"]["m.relates_to"] = json!({ "m.in_reply_to": original });
        replies.push(reply);
    }
    sync_room(&talk.server, &talk.bob, "1", &replies).await;
    let room = joined_room(&talk.bob);
    let timeline = room.timeline().await.unwrap();
    let mut names = NameCache::new(room.clone());
    let items = timeline.items().await;
    let mut shown = names.map_items(items.iter()).await;

    let not_found = json!({ "errcode": "M_NOT_FOUND", "error": "Event not found." });
    Mock::given(path_regex("/rooms/.*/event/.*gone"))
        .respond_with(ResponseTemplate::new(404).set_body_json(not_found))
        .mount(talk.server.server())
        .await;
    let busy = Mock::given(path_regex("/rooms/.*/event/.*later"))
        .respond_with(ResponseTemplate::new(502))
        .mount_as_scoped(talk.server.server())
        .await;
    let (wanted, originals) = names.take_wanted_originals();
    assert_eq!(wanted.len(), 2);
    for (_, id) in wanted {
        originals.add(id.clone(), quotes::load(&room, &id).await);
        replace(&mut shown, names.show_original(&items, &id).await);
    }
    assert_eq!(quote_marks(&shown), [None, None]);
    drop(busy);

    let original = message("$later:example.org", ENCRYPTED_SINCE + 1);
    answer(&talk.server, "/rooms/.*/event/.*later", original).await;
    names.want_failed_originals();
    // Not the one the server does not have.
    let (wanted, originals) = names.take_wanted_originals();
    assert_eq!(wanted.len(), 1);
    let (_, id) = &wanted[0];
    assert_eq!(*id, "$later:example.org");
    originals.add(id.clone(), quotes::load(&room, id).await);
    replace(&mut shown, names.show_original(&items, id).await);
    let clear = Some(TrustReason::SentInClear);
    assert_eq!(quote_marks(&shown), [Some(clear), None]);
    names.want_failed_originals();
    assert!(names.take_wanted_originals().0.is_empty());
}

/// They may fail again, and the messages on screen would wait for that.
#[tokio::test]
async fn quotes_that_failed_before_come_after_the_new_ones() {
    let talk = Talk::new().await;
    let mut replies = Vec::new();
    for id in ["older", "newer", "failed"] {
        let mut reply = message(&format!("$reply-to-{id}:example.org"), 5_000);
        let original = json!({ "event_id": format!("${id}:example.org") });
        reply["content"]["m.relates_to"] = json!({ "m.in_reply_to": original });
        replies.push(reply);
    }
    sync_room(&talk.server, &talk.bob, "1", &replies).await;
    let room = joined_room(&talk.bob);
    let timeline = room.timeline().await.unwrap();
    // The room was open before.
    let originals = quotes::Originals::default();
    let failed = event_id!("$failed:example.org").to_owned();
    originals.add(failed, quotes::Loaded::Failed);
    let mut names = NameCache::new(room).with_originals(originals);
    names.map_items(timeline.items().await.iter()).await;
    names.want_failed_originals();
    let (mut wanted, _) = names.take_wanted_originals();
    // The last one is loaded first.
    wanted.sort_by_key(|(place, _)| *place);
    let wanted: Vec<_> = wanted.iter().map(|(_, id)| id.as_str()).collect();
    assert_eq!(
        wanted,
        [
            "$failed:example.org",
            "$older:example.org",
            "$newer:example.org"
        ]
    );
}

#[tokio::test]
async fn a_notification_has_the_mark_of_its_message() {
    let talk = Talk::new().await;
    let device = talk.device_of_alice("ALICE").await;
    let (events, notified) = async_channel::unbounded();
    let notifications = Arc::new(Notifications::new());
    notifications.register(&talk.bob, events).await;
    // The push rules need to know who Bob is in the room.
    joined_room(&talk.bob).sync_members().await.unwrap();
    let tomorrow = u64::from(MilliSecondsSinceUnixEpoch::now().0) + 86_400_000;
    let next = async || loop {
        let event = notified.recv();
        let event = tokio::time::timeout(Duration::from_secs(20), event).await;
        if let CoreEvent::Notification { body, .. } = event.expect("no notification").unwrap() {
            return body;
        }
    };

    let clear = message("$clear", tomorrow);
    sync_room(&talk.server, &talk.bob, "1", &[clear]).await;
    assert_eq!(next().await, "⚠ $clear");

    let mut unsigned = talk.write(&device, "$unsigned").await;
    unsigned["origin_server_ts"] = json!(tomorrow);
    sync_room(&talk.server, &talk.bob, "2", &[unsigned]).await;
    assert_eq!(next().await, "⚠ $unsigned");

    let encryption = device.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    talk.bob_asks_for_her_keys().await;
    let mut signed = talk.write(&device, "$signed").await;
    signed["origin_server_ts"] = json!(tomorrow);
    sync_room(&talk.server, &talk.bob, "3", &[signed]).await;
    assert_eq!(next().await, "$signed");
}
