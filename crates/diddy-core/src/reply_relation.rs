//! What a message that answers another one says about it, for what the SDK has
//! no reply of its own for: stickers and scheduled messages.

use anyhow::Result;
use matrix_sdk::Room;
use matrix_sdk::ruma::events::relation::{Reply, Thread};
use matrix_sdk::ruma::events::room::message::Relation;
use matrix_sdk::ruma::{EventId, OwnedEventId};
use matrix_sdk::serde_helpers::extract_thread_root;

/// An answer to `event_id`. It stays in the thread that message is in, where
/// it would otherwise show in the room only.
pub(crate) fn reply_relation<C>(
    event_id: OwnedEventId,
    thread_root: Option<OwnedEventId>,
) -> Relation<C> {
    match thread_root {
        Some(root) => Relation::Thread(Thread::reply(root, event_id)),
        None => Relation::Reply(Reply::with_event_id(event_id)),
    }
}

/// The thread a message is in, from the local cache or else from the server.
/// The first message of a thread is not in it.
pub(crate) async fn thread_root_of(room: &Room, id: &EventId) -> Result<Option<OwnedEventId>> {
    let event = room
        .load_or_fetch_event(id, None)
        .await
        .map_err(crate::tasks::error)?;
    Ok(extract_thread_root(event.raw()))
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::serde::Raw;
    use matrix_sdk::ruma::{event_id, room_id};
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use serde_json::{Value, json};

    use super::*;

    fn wire(id: &EventId, thread_root: Option<OwnedEventId>) -> Value {
        let relation = reply_relation::<()>(id.to_owned(), thread_root);
        serde_json::to_value(relation).unwrap()["m.relates_to"].take()
    }

    /// The answer to a message in a thread says so, or it shows up in the room
    /// for everyone, away from what it answers.
    #[tokio::test]
    async fn an_answer_stays_in_the_thread_of_the_message() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        let answered = event_id!("$answered:example.org");
        let in_thread = json!({ "rel_type": "m.thread", "event_id": "$root:example.org" });
        let is_reply = json!({ "m.in_reply_to": { "event_id": "$other:example.org" } });
        for (relation, expected) in [
            (
                in_thread,
                json!({
                    "rel_type": "m.thread",
                    "event_id": "$root:example.org",
                    "m.in_reply_to": { "event_id": "$answered:example.org" },
                }),
            ),
            (
                is_reply,
                json!({ "m.in_reply_to": { "event_id": "$answered:example.org" } }),
            ),
        ] {
            let event = json!({
                "type": "m.room.message",
                "event_id": answered,
                "sender": "@ava:example.org",
                "origin_server_ts": 1,
                "content": { "msgtype": "m.text", "body": "hi", "m.relates_to": relation },
            });
            let raw = Raw::new(&event).unwrap().cast_unchecked();
            let _mock = server
                .mock_room_event()
                .ok(matrix_sdk::deserialized_responses::TimelineEvent::from_plaintext(raw))
                .mount_as_scoped()
                .await;
            let root = thread_root_of(&room, answered).await.unwrap();
            assert_eq!(wire(answered, root), expected);
        }
    }

    /// Better not sent, with the reason, than sent to the wrong place.
    #[tokio::test]
    async fn a_message_that_cannot_be_read_is_not_taken_for_one_without_a_thread() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        // The mock server does not know the endpoint.
        let read = thread_root_of(&room, event_id!("$gone:example.org")).await;
        assert!(read.is_err());
    }
}
