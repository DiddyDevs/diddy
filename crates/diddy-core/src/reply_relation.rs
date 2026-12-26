//! What a message that answers another one says about it.
//!
//! The SDK can do that for texts and files, but overlooks the thread of a
//! sticker (ruma's `relation()` leaves stickers out). A text in a thread whose
//! last message is a sticker then began a thread on the sticker, which the
//! server refuses, and the answer to such a sticker left the thread. And what
//! answers a message of a thread from the room, it sends into the thread as if
//! it answered nothing.

use anyhow::{Context as _, Result};
use matrix_sdk::Room;
use matrix_sdk::room::reply::{EnforceThread, Reply as FileReply};
use matrix_sdk::ruma::events::AnySyncTimelineEvent;
use matrix_sdk::ruma::events::relation::{Reply, Thread};
use matrix_sdk::ruma::events::room::encrypted;
use matrix_sdk::ruma::events::room::message::{
    AddMentions, ForwardThread, Relation, ReplyMetadata, ReplyWithinThread,
    RoomMessageEventContent, RoomMessageEventContentWithoutRelation,
};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedUserId, UserId};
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

/// `content` as the answer of `own_user` to `answered`, in the thread that is
/// in. `in_thread`: written in the panel of a thread, which begins there if
/// `answered` is its first message.
pub(crate) fn text_answer(
    content: RoomMessageEventContentWithoutRelation,
    answered: &Raw<AnySyncTimelineEvent>,
    own_user: &UserId,
    in_thread: bool,
) -> Result<RoomMessageEventContent> {
    let event_id = event_id_of(answered)?;
    let sender: OwnedUserId = answered
        .get_field("sender")?
        .context("the answered message has no sender")?;
    let thread = extract_thread_root(answered).map(|root| Thread::plain(root, event_id.clone()));
    let metadata = ReplyMetadata::new(&event_id, &sender, thread.as_ref());
    // Nobody is told of their own message.
    let mention = if sender == own_user {
        AddMentions::No
    } else {
        AddMentions::Yes
    };
    // `ForwardThread::Yes` would keep the thread too, but as if it answered nothing.
    Ok(if in_thread || thread.is_some() {
        content.make_for_thread(metadata, ReplyWithinThread::Yes, mention)
    } else {
        content.make_reply_to(metadata, ForwardThread::No, mention)
    })
}

/// What the SDK is told about a file that answers `answered`; `in_thread` as
/// in [`text_answer`]. Where it would overlook the thread, the file goes there
/// without the answer: it takes nothing else.
pub(crate) fn file_answer(
    answered: &Raw<AnySyncTimelineEvent>,
    in_thread: bool,
) -> Result<FileReply> {
    let event_id = event_id_of(answered)?;
    let (event_id, enforce_thread) = match extract_thread_root(answered) {
        Some(root) if !thread_is_seen(answered) => {
            (root, EnforceThread::Threaded(ReplyWithinThread::No))
        }
        Some(_) => (event_id, EnforceThread::Threaded(ReplyWithinThread::Yes)),
        None if in_thread => (event_id, EnforceThread::Threaded(ReplyWithinThread::Yes)),
        None => (event_id, EnforceThread::Unthreaded),
    };
    Ok(FileReply {
        event_id,
        enforce_thread,
        add_mentions: AddMentions::Yes,
    })
}

fn event_id_of(event: &Raw<AnySyncTimelineEvent>) -> Result<OwnedEventId> {
    event
        .get_field("event_id")?
        .context("the answered message has no ID")
}

/// Whether the SDK notices that the message is in a thread.
fn thread_is_seen(event: &Raw<AnySyncTimelineEvent>) -> bool {
    let Ok(AnySyncTimelineEvent::MessageLike(event)) = event.deserialize() else {
        return false;
    };
    let relation = event
        .original_content()
        .and_then(|content| content.relation());
    matches!(relation, Some(encrypted::Relation::Thread(_)))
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
    use matrix_sdk::ruma::{event_id, room_id, user_id};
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

    fn message(kind: &str, thread_root: Option<&str>) -> Raw<AnySyncTimelineEvent> {
        let mut content =
            json!({ "body": "hi", "msgtype": "m.text", "url": "mxc://x/y", "info": {} });
        if let Some(root) = thread_root {
            content["m.relates_to"] = json!({ "rel_type": "m.thread", "event_id": root });
        }
        let event = json!({
            "type": kind,
            "event_id": "$answered",
            "sender": "@ava:example.org",
            "origin_server_ts": 1,
            "content": content,
        });
        Raw::new(&event).unwrap().cast_unchecked()
    }

    #[test]
    fn a_text_answers_a_sticker_in_its_thread() {
        let answer = |event: &Raw<AnySyncTimelineEvent>, own: &UserId, in_thread| {
            let text = RoomMessageEventContentWithoutRelation::text_plain("yes");
            let content = text_answer(text, event, own, in_thread).unwrap();
            let content = serde_json::to_value(content).unwrap();
            (
                content["m.relates_to"].clone(),
                content["m.mentions"].clone(),
            )
        };
        let me = user_id!("@me:example.org");
        let answered = json!({ "event_id": "$answered" });
        for kind in ["m.room.message", "m.sticker"] {
            let threaded = message(kind, Some("$root"));
            for in_thread in [false, true] {
                let (relation, mentions) = answer(&threaded, me, in_thread);
                assert_eq!(
                    relation,
                    json!({ "rel_type": "m.thread", "event_id": "$root", "m.in_reply_to": answered }),
                    "{kind}"
                );
                assert_eq!(mentions, json!({ "user_ids": ["@ava:example.org"] }));
            }
            // The first message of a thread is not in it.
            let first = message(kind, None);
            assert_eq!(
                answer(&first, me, false).0,
                json!({ "m.in_reply_to": answered })
            );
            assert_eq!(answer(&first, me, true).0["event_id"], "$answered");
        }
        let own = answer(
            &message("m.sticker", None),
            user_id!("@ava:example.org"),
            false,
        );
        assert_eq!(own.1.get("user_ids"), None);
    }

    #[test]
    fn a_file_stays_in_the_thread_of_the_sticker_it_answers() {
        let answer = |event, in_thread| {
            let reply = file_answer(&event, in_thread).unwrap();
            (reply.event_id.to_string(), reply.enforce_thread)
        };
        let answered = |event| answer(event, false);
        let unthreaded = ("$answered".to_owned(), EnforceThread::Unthreaded);
        assert_eq!(answered(message("m.room.message", None)), unthreaded);
        assert_eq!(answered(message("m.sticker", None)), unthreaded);
        assert_eq!(
            answered(message("m.room.message", Some("$root"))),
            (
                "$answered".to_owned(),
                EnforceThread::Threaded(ReplyWithinThread::Yes)
            )
        );
        assert_eq!(
            answered(message("m.sticker", Some("$root"))),
            (
                "$root".to_owned(),
                EnforceThread::Threaded(ReplyWithinThread::No)
            )
        );
        // Its first message has no thread yet.
        assert_eq!(
            answer(message("m.sticker", None), true),
            (
                "$answered".to_owned(),
                EnforceThread::Threaded(ReplyWithinThread::Yes)
            )
        );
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
