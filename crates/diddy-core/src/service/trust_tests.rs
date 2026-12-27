//! The marks of messages in the lists that show only a line of them: the last
//! message of a room and the thread list (#934).

use std::collections::BTreeMap;

use matrix_sdk_ui::timeline::RoomExt as _;
use serde_json::{Value, json};
use web_time::Duration;

use super::*;
use crate::trust::server_tests::{ENCRYPTED_SINCE, Talk, answer, joined_room, message, sync_room};
use crate::trust::{TrustReason, TrustWarning};
use crate::{PreviewText, ThreadListEntry};

const UNSIGNED: Option<TrustReason> = Some(TrustReason::UnsignedDevice);
const IN_CLEAR: Option<TrustReason> = Some(TrustReason::SentInClear);

fn reason(warning: Option<TrustWarning>) -> Option<TrustReason> {
    warning.map(|warning| warning.reason)
}

/// Returns once `shown` finds `wanted` in an event.
async fn wait<T: std::fmt::Debug + PartialEq>(
    events: &async_channel::Receiver<CoreEvent>,
    wanted: T,
    shown: impl Fn(CoreEvent) -> Option<T>,
) {
    let mut last = None;
    let found = async {
        while last.as_ref() != Some(&wanted) {
            last = shown(events.recv().await.unwrap()).or(last.take());
        }
    };
    let in_time = tokio::time::timeout(Duration::from_secs(20), found).await;
    assert!(in_time.is_ok(), "{last:?} did not become {wanted:?}");
}

#[tokio::test]
async fn the_last_message_of_a_room_has_its_mark() {
    let talk = Talk::new().await;
    let device = talk.device_of_alice("ALICE").await;
    // What the room list of the SDK does for the rooms it shows.
    let _timeline = joined_room(&talk.bob).timeline().await.unwrap();
    let latest = talk.bob.latest_events().await.unwrap();
    let room_id = joined_room(&talk.bob).room_id().to_owned();
    latest.listen_to_room(&room_id).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (core, events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    let (announce, announced) = tokio::sync::oneshot::channel();
    announce.send(()).unwrap();
    let (shown, _) = tokio::sync::oneshot::channel();
    let watcher = tokio::spawn(core.clone().watch_rooms(talk.bob.clone(), announced, shown));
    let shows = async |id: &str, mark: Option<TrustReason>| {
        let wanted = (PreviewText::Written(id.into()), mark);
        wait(&events, wanted, |event| {
            let CoreEvent::Rooms(rooms) = event else {
                return None;
            };
            let latest = rooms.first()?.latest.as_ref()?;
            Some((latest.text.clone(), reason(latest.trust)))
        })
        .await;
    };

    let secret = talk.write(&device, "$secret:example.org").await;
    sync_room(&talk.server, &talk.bob, "1", &[secret]).await;
    shows("$secret:example.org", UNSIGNED).await;
    // Nothing comes in the room when a device is verified.
    let encryption = device.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    talk.bob_asks_for_her_keys().await;
    shows("$secret:example.org", None).await;

    let clear = message("$clear:example.org", ENCRYPTED_SINCE + 1);
    sync_room(&talk.server, &talk.bob, "2", &[clear]).await;
    shows("$clear:example.org", IN_CLEAR).await;
    watcher.abort();
}

/// `root` the way the server lists a thread that has one reply.
fn thread(mut root: Value, latest: &Value) -> Value {
    root["unsigned"]["m.relations"]["m.thread"] = json!({
        "latest_event": latest, "count": 1, "current_user_participated": false,
    });
    root
}

#[tokio::test]
async fn the_messages_of_the_thread_list_have_their_marks() {
    let talk = Talk::new().await;
    let device = talk.device_of_alice("ALICE").await;
    let secret = talk.write(&device, "$secret:example.org").await;
    let other = talk.write(&device, "$other:example.org").await;
    let reply = talk.write(&device, "$reply:example.org").await;
    // Claims to be from before encryption, but answers an encrypted message.
    let backdated = message("$backdated:example.org", 500);
    let clear = message("$clear:example.org", ENCRYPTED_SINCE + 1);
    let threads = [
        thread(secret, &reply),
        thread(other, &backdated),
        thread(clear, &backdated),
    ];
    answer(
        &talk.server,
        "/rooms/.*/threads",
        json!({ "chunk": threads }),
    )
    .await;
    let room = joined_room(&talk.bob);
    let timeline = Arc::new(room.timeline().await.unwrap());
    let dir = tempfile::tempdir().unwrap();
    let (core, events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    let watcher = core.watch_threads(room, timeline);
    // The marks of the first message and of the latest reply of each thread.
    type Marks = (Option<TrustReason>, Option<TrustReason>);
    let shows = async |secret: Marks, other: Marks, clear: Marks| {
        let wanted = [("$secret", secret), ("$other", other), ("$clear", clear)]
            .map(|(root, marks)| (format!("{root}:example.org"), marks))
            .into();
        wait(&events, wanted, |event| {
            let CoreEvent::RoomThreads { threads, .. } = event else {
                return None;
            };
            let marks = |thread: ThreadListEntry| {
                let marks = (reason(thread.root_trust), reason(thread.latest_trust));
                (thread.root_event_id, marks)
            };
            Some(
                threads
                    .list
                    .into_iter()
                    .map(marks)
                    .collect::<BTreeMap<_, _>>(),
            )
        })
        .await;
    };

    let maybe = Some(TrustReason::MaybeBeforeEncryption);
    shows(
        (UNSIGNED, UNSIGNED),
        (UNSIGNED, IN_CLEAR),
        (IN_CLEAR, maybe),
    )
    .await;
    let encryption = device.encryption();
    encryption.bootstrap_cross_signing(None).await.unwrap();
    talk.bob_asks_for_her_keys().await;
    shows((None, None), (None, IN_CLEAR), (IN_CLEAR, maybe)).await;

    let mut answered = message("$answer:example.org", ENCRYPTED_SINCE + 2);
    answered["content"]["m.relates_to"] =
        json!({ "rel_type": "m.thread", "event_id": "$secret:example.org" });
    sync_room(&talk.server, &talk.bob, "1", &[answered]).await;
    shows((None, IN_CLEAR), (None, IN_CLEAR), (IN_CLEAR, maybe)).await;
    watcher.abort();
}
