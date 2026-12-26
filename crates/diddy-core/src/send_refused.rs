//! Takes back what the homeserver refused for good, where no row of the
//! timeline can offer to retry or discard it: a reaction, a vote, the end of a
//! poll, an edit or a deletion.
//!
//! The SDK parks a refused request at the head of its room's send queue until
//! it is retried or discarded, and everything sent after it waits. A message
//! has a row that says so, with both buttons. These have none: the timeline
//! went on showing the reaction as sent, while no later message of the room
//! ever left, not even after a restart.

use matrix_sdk::ruma::api::error::{ErrorBody, ErrorKind};
use matrix_sdk::ruma::events::AnyMessageLikeEventContent;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{RoomId, TransactionId};
use matrix_sdk::send_queue::{
    LocalEcho, LocalEchoContent, RoomSendQueueUpdate, SendHandle, SendQueueUpdate,
};
use matrix_sdk::store::QueueWedgeError;
use matrix_sdk::{Client, Error};
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

/// Something of ours that the homeserver did not accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Reaction,
    Vote,
    PollEnd,
    Edit,
    Deletion,
}

impl Refused {
    /// What the user sees is undone now.
    pub fn title(self) -> &'static str {
        match self {
            Refused::Reaction => diddy_i18n::t!("Your reaction was not sent"),
            Refused::Vote => diddy_i18n::t!("Your vote was not sent"),
            Refused::PollEnd => diddy_i18n::t!("The poll was not ended"),
            Refused::Edit => diddy_i18n::t!("Your edit was not saved"),
            Refused::Deletion => diddy_i18n::t!("The message was not deleted"),
        }
    }

    /// What an event is that has no row of its own; `None` if it has one.
    fn of_event(event_type: &str, content: &Raw<AnyMessageLikeEventContent>) -> Option<Self> {
        match event_type {
            "m.reaction" => return Some(Refused::Reaction),
            "m.poll.response" | "org.matrix.msc3381.poll.response" => return Some(Refused::Vote),
            "m.poll.end" | "org.matrix.msc3381.poll.end" => return Some(Refused::PollEnd),
            _ => {}
        }
        let relation = content.get_field::<serde_json::Value>("m.relates_to");
        let relation = relation.ok().flatten()?;
        (relation.get("rel_type")?.as_str()? == "m.replace").then_some(Refused::Edit)
    }
}

/// A request without a row, how to take it back, and why it is parked, if it
/// is.
struct Rowless {
    what: Refused,
    handle: SendHandle,
    parked: Option<QueueWedgeError>,
}

fn rowless(echo: LocalEcho) -> Option<Rowless> {
    match echo.content {
        LocalEchoContent::Event {
            serialized_event,
            send_handle,
            send_error,
        } => {
            let (content, event_type) = serialized_event.raw();
            Some(Rowless {
                what: Refused::of_event(event_type, content)?,
                handle: send_handle,
                parked: send_error,
            })
        }
        LocalEchoContent::Redaction {
            send_handle,
            send_error,
            ..
        } => Some(Rowless {
            what: Refused::Deletion,
            handle: send_handle,
            parked: send_error,
        }),
        // Waits for the message it belongs to and is never sent as this.
        LocalEchoContent::React { .. } => None,
    }
}

/// Why it was refused, in words. `None` if there is nothing to tell: the
/// reaction is there already, sent from another session.
fn reason(error: &Error) -> Option<String> {
    if let Some((words, _)) = crate::encryption::refused_send(&QueueWedgeError::from(error)) {
        return Some(words);
    }
    if let Some(refusal) = error.as_client_api_error()
        && let ErrorBody::Standard(body) = &refusal.body
    {
        if matches!(body.kind, ErrorKind::DuplicateAnnotation) {
            return None;
        }
        let words = body.message.trim();
        if !matches!(body.kind, ErrorKind::TooLarge) && !words.is_empty() {
            return Some(words.to_owned());
        }
    }
    Some(crate::media_message::send_failure_text(
        &error.to_string(),
        None,
    ))
}

/// Runs until the client is dropped. `tell` hears what was taken back and why.
pub(crate) async fn watch(client: Client, tell: impl Fn(Refused, String)) {
    let mut updates = client.send_queue().subscribe();
    retry_parked(&client).await;
    loop {
        match updates.recv().await {
            Ok(SendQueueUpdate {
                room_id,
                update:
                    RoomSendQueueUpdate::SendError {
                        transaction_id,
                        error,
                        is_recoverable: false,
                    },
            }) => {
                if let Some(what) = take_back(&client, &room_id, &transaction_id).await
                    && let Some(reason) = reason(&error)
                {
                    tell(what, reason);
                }
            }
            Ok(_) => {}
            Err(RecvError::Lagged(missed)) => {
                warn!(missed, "missed send errors, looking for parked requests");
                retry_parked(&client).await;
            }
            Err(RecvError::Closed) => break,
        }
    }
}

/// Discards a refused request that has no row, which also undoes it in the
/// timeline and lets the next one go. Returns what it was.
async fn take_back(
    client: &Client,
    room_id: &RoomId,
    transaction_id: &TransactionId,
) -> Option<Refused> {
    let queue = client.get_room(room_id)?.send_queue();
    let echoes = match queue.subscribe().await {
        Ok((echoes, _)) => echoes,
        Err(err) => {
            warn!("could not read the send queue: {err}");
            return None;
        }
    };
    let refused = echoes
        .into_iter()
        .find(|echo| echo.transaction_id == transaction_id)
        .and_then(rowless)?;
    // The SDK sends these by itself after the next sign-in.
    if matches!(refused.parked, Some(QueueWedgeError::ExpiredAccessToken)) {
        return None;
    }
    match refused.handle.abort().await {
        Ok(true) => Some(refused.what),
        Ok(false) => None,
        Err(err) => {
            warn!("could not discard a refused request: {err}");
            None
        }
    }
}

/// Sends what an earlier run left parked once more: why it was refused is
/// only known as text by now, and may have passed. Refused again, it is taken
/// back like any other.
async fn retry_parked(client: &Client) {
    let echoes = match client.send_queue().local_echoes().await {
        Ok(echoes) => echoes,
        Err(err) => {
            warn!("could not read the send queues: {err}");
            return;
        }
    };
    for parked in echoes.into_values().flatten().filter_map(rowless) {
        if parked.parked.is_some()
            && let Err(err) = parked.handle.unwedge().await
        {
            warn!("could not send a parked request again: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use matrix_sdk::config::StoreConfig;
    use matrix_sdk::ruma::events::reaction::ReactionEventContent;
    use matrix_sdk::ruma::events::relation::Annotation;
    use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
    use matrix_sdk::ruma::{event_id, room_id};
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use matrix_sdk::{MemoryStore, Room, cross_process_lock::CrossProcessLockConfig};
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;

    fn kind(event_type: &str, content: serde_json::Value) -> Option<Refused> {
        let raw = Raw::new(&content).unwrap().cast_unchecked();
        Refused::of_event(event_type, &raw)
    }

    #[test]
    fn only_what_has_no_row_is_taken_back() {
        assert_eq!(kind("m.reaction", json!({})), Some(Refused::Reaction));
        assert_eq!(
            kind("org.matrix.msc3381.poll.response", json!({})),
            Some(Refused::Vote)
        );
        assert_eq!(
            kind("org.matrix.msc3381.poll.end", json!({})),
            Some(Refused::PollEnd)
        );
        let edit = json!({ "body": "* b", "m.relates_to": { "rel_type": "m.replace" } });
        assert_eq!(kind("m.room.message", edit), Some(Refused::Edit));

        assert_eq!(kind("m.room.message", json!({ "body": "a" })), None);
        let thread = json!({ "body": "a", "m.relates_to": { "rel_type": "m.thread" } });
        assert_eq!(kind("m.room.message", thread), None);
        let reply = json!({ "body": "a", "m.relates_to": { "m.in_reply_to": {} } });
        assert_eq!(kind("m.room.message", reply), None);
        assert_eq!(kind("org.matrix.msc3381.poll.start", json!({})), None);
    }

    /// Answers every reaction with an error and accepts every message.
    async fn refuse_reactions(server: &MatrixMockServer, status: u16, body: serde_json::Value) {
        server.mock_room_state_encryption().plain().mount().await;
        server
            .mock_room_send()
            .for_type("m.reaction".into())
            .respond_with_code_and_json(status, body)
            .mount()
            .await;
        server
            .mock_room_send()
            .for_type("m.room.message".into())
            .ok(event_id!("$sent"))
            .mount()
            .await;
    }

    async fn react(room: &Room) {
        let to = Annotation::new(event_id!("$message").to_owned(), "👍".to_owned());
        let reaction = AnyMessageLikeEventContent::Reaction(ReactionEventContent::new(to));
        room.send_queue().send(reaction).await.unwrap();
    }

    async fn write(room: &Room) {
        let text = RoomMessageEventContent::text_plain("later");
        room.send_queue().send(text.into()).await.unwrap();
    }

    fn start_watching(client: &Client) -> mpsc::UnboundedReceiver<(Refused, String)> {
        let (told, hear) = mpsc::unbounded_channel();
        tokio::spawn(watch(client.clone(), move |what, reason| {
            let _ = told.send((what, reason));
        }));
        hear
    }

    async fn wait_for(
        updates: &mut tokio::sync::broadcast::Receiver<SendQueueUpdate>,
        wanted: impl Fn(&RoomSendQueueUpdate) -> bool,
    ) {
        let found = async { while !wanted(&updates.recv().await.unwrap().update) {} };
        tokio::time::timeout(Duration::from_secs(30), found)
            .await
            .expect("the send queue stands still");
    }

    fn is_sent(update: &RoomSendQueueUpdate) -> bool {
        matches!(update, RoomSendQueueUpdate::SentEvent { .. })
    }

    #[tokio::test]
    async fn a_refused_reaction_does_not_hold_up_the_next_message() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        let refusal = json!({ "errcode": "M_FORBIDDEN", "error": "You may not react." });
        refuse_reactions(&server, 403, refusal).await;

        let mut told = start_watching(&client);
        let mut updates = client.send_queue().subscribe();
        // The watcher subscribes on its first poll.
        tokio::task::yield_now().await;
        react(&room).await;
        write(&room).await;

        wait_for(&mut updates, is_sent).await;
        assert_eq!(
            told.recv().await,
            Some((Refused::Reaction, "You may not react.".to_owned()))
        );
        assert!(room.send_queue().subscribe().await.unwrap().0.is_empty());
    }

    #[tokio::test]
    async fn a_reaction_that_is_there_already_is_dropped_without_a_word() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        let refusal = json!({ "errcode": "M_DUPLICATE_ANNOTATION", "error": "Twice." });
        refuse_reactions(&server, 400, refusal).await;

        let mut told = start_watching(&client);
        let mut updates = client.send_queue().subscribe();
        tokio::task::yield_now().await;
        react(&room).await;
        write(&room).await;

        wait_for(&mut updates, is_sent).await;
        assert!(told.try_recv().is_err());
    }

    /// An older version left the reaction parked: the room works again after
    /// the next start.
    #[tokio::test]
    async fn a_request_parked_in_the_last_run_does_not_hold_up_the_room() {
        let server = MatrixMockServer::new().await;
        let store = Arc::new(MemoryStore::new());
        let start = || {
            server.client_builder().on_builder(|builder| {
                builder.store_config(
                    StoreConfig::new(CrossProcessLockConfig::SingleProcess)
                        .state_store(store.clone()),
                )
            })
        };
        let last_run = start().build().await;
        let room = server
            .sync_joined_room(&last_run, room_id!("!r:example.org"))
            .await;
        let refusal = json!({ "errcode": "M_FORBIDDEN", "error": "You may not react." });
        refuse_reactions(&server, 403, refusal).await;
        let mut updates = last_run.send_queue().subscribe();
        react(&room).await;
        write(&room).await;
        wait_for(&mut updates, |update| {
            matches!(update, RoomSendQueueUpdate::SendError { .. })
        })
        .await;
        drop((room, last_run));

        let client = start().build().await;
        let mut updates = client.send_queue().subscribe();
        let mut told = start_watching(&client);
        wait_for(&mut updates, is_sent).await;
        assert_eq!(
            told.recv().await.map(|(what, _)| what),
            Some(Refused::Reaction)
        );
    }

    #[tokio::test]
    async fn a_refused_message_stays_for_the_user_to_decide() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        server.mock_room_state_encryption().plain().mount().await;
        let refusal = json!({ "errcode": "M_FORBIDDEN", "error": "You may not write." });
        server
            .mock_room_send()
            .respond_with_code_and_json(403, refusal)
            .mount()
            .await;

        let mut told = start_watching(&client);
        let mut updates = client.send_queue().subscribe();
        tokio::task::yield_now().await;
        write(&room).await;
        wait_for(&mut updates, |update| {
            matches!(update, RoomSendQueueUpdate::SendError { .. })
        })
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(told.try_recv().is_err());
        assert_eq!(room.send_queue().subscribe().await.unwrap().0.len(), 1);
    }
}
