//! Brings a room's send queue back after a send failed for a reason that may
//! pass, such as a lost connection or a hiccup of the server.
//!
//! The SDK switches a room's queue off after such a failure and leaves
//! switching it on again to the app. Without that the queue stays off for the
//! rest of the session: every new message waits as a grey local echo and is
//! never sent (#604).
//!
//! It also starts the queues of the rooms that had unsent messages when Diddy
//! was closed. The SDK starts a queue when something uses its room, so they
//! would wait until somebody opens the room.

use std::collections::HashMap;
use std::time::Duration;

use matrix_sdk::Client;
use matrix_sdk::ruma::OwnedRoomId;
use matrix_sdk::send_queue::{RoomSendQueueUpdate, SendQueueUpdate};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, warn};

/// How long to wait after the first failure in a row.
const FIRST_RETRY: Duration = Duration::from_secs(2);
/// The longest wait between two tries: the message should go out soon after
/// the connection is back.
const LONGEST_RETRY: Duration = Duration::from_secs(30);

/// How long to wait before the next try, after `failures` failed sends in a
/// row: doubles each time, up to [`LONGEST_RETRY`].
fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_RETRY
        .saturating_mul(1 << doublings)
        .min(LONGEST_RETRY)
}

/// Failed sends in a row, per room.
#[derive(Default)]
struct Failures(HashMap<OwnedRoomId, u32>);

impl Failures {
    /// Counts a failed send and returns how many failed in a row.
    fn failed(&mut self, room: &OwnedRoomId) -> u32 {
        let count = self.0.entry(room.clone()).or_default();
        *count = count.saturating_add(1);
        *count
    }

    /// A send went through: the next failure starts over with a short wait.
    fn sent(&mut self, room: &OwnedRoomId) {
        self.0.remove(room);
    }

    /// The connection is back. What failed without it says nothing about now: a send that still
    /// waits for the old connection and fails next is tried again soon.
    fn connected(&mut self) {
        self.0.clear();
    }
}

/// Runs until the client is dropped. `connected` changes whenever the sync gets through again:
/// what waits then goes out at once instead of at the next try.
pub(crate) async fn watch(client: Client, mut connected: tokio::sync::watch::Receiver<()>) {
    let queue = client.send_queue();
    // Subscribe to both before the first message can fail.
    let mut errors = queue.subscribe_errors();
    let mut updates = queue.subscribe();
    let mut failures = Failures::default();
    queue.respawn_tasks_for_rooms_with_unsent_requests().await;
    loop {
        tokio::select! {
            error = errors.recv() => match error {
                Ok(error) if error.is_recoverable => {
                    let delay = retry_delay(failures.failed(&error.room_id));
                    debug!(room = %error.room_id, ?delay, "sending failed, trying again");
                    let client = client.clone();
                    crate::tasks::spawn(async move {
                        crate::tasks::time::sleep(delay).await;
                        if let Some(room) = client.get_room(&error.room_id) {
                            room.send_queue().set_enabled(true);
                        }
                    });
                }
                // Not worth a retry: the event is held back and the user can
                // send it again or discard it.
                Ok(_) => {}
                Err(RecvError::Lagged(missed)) => {
                    // Some room may be off without our knowing which.
                    warn!(missed, "missed send errors, switching the send queues on");
                    client.send_queue().set_enabled(true).await;
                }
                Err(RecvError::Closed) => break,
            },
            Ok(()) = connected.changed() => {
                failures.connected();
                queue.set_enabled(true).await;
            }
            update = updates.recv() => match update {
                Ok(SendQueueUpdate { room_id, update: RoomSendQueueUpdate::SentEvent { .. } }) => {
                    failures.sent(&room_id);
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use matrix_sdk::config::StoreConfig;
    use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
    use matrix_sdk::ruma::{event_id, room_id};
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use matrix_sdk::{MemoryStore, cross_process_lock::CrossProcessLockConfig};

    use super::*;

    /// A message written without a connection, then Diddy was closed: it goes
    /// out at the next start, without opening the room.
    #[tokio::test]
    async fn messages_left_from_the_last_run_are_sent() {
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
        last_run.send_queue().set_enabled(false).await;
        room.send_queue()
            .send(RoomMessageEventContent::text_plain("still here").into())
            .await
            .unwrap();
        drop((room, last_run));

        server.mock_room_state_encryption().plain().mount().await;
        server
            .mock_room_send()
            .ok(event_id!("$sent"))
            .mock_once()
            .mount()
            .await;
        let client = start().build().await;
        let mut updates = client.send_queue().subscribe();
        let (_connected, connection) = tokio::sync::watch::channel(());
        let watching = tokio::spawn(watch(client.clone(), connection));
        let sent = async {
            loop {
                if let RoomSendQueueUpdate::SentEvent { .. } = updates.recv().await.unwrap().update
                {
                    break;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), sent)
            .await
            .expect("the message was never sent");
        watching.abort();
    }

    /// A message that failed goes out as soon as the connection is back, not only when its wait
    /// for the next try is over.
    #[tokio::test]
    async fn the_connection_coming_back_sends_at_once() {
        let server = MatrixMockServer::new().await;
        server.mock_room_state_encryption().plain().mount().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        let (connected, connection) = tokio::sync::watch::channel(());
        let mut errors = client.send_queue().subscribe_errors();
        let mut updates = client.send_queue().subscribe();
        let watching = tokio::spawn(watch(client.clone(), connection));
        let refusing = server.mock_room_send().error500().mount_as_scoped().await;
        room.send_queue()
            .send(RoomMessageEventContent::text_plain("on the train").into())
            .await
            .unwrap();
        assert!(errors.recv().await.unwrap().is_recoverable);
        drop(refusing);
        server.mock_room_send().ok(event_id!("$sent")).mount().await;
        let back = std::time::Instant::now();
        connected.send_replace(());
        let sent = async {
            while !matches!(
                updates.recv().await.unwrap().update,
                RoomSendQueueUpdate::SentEvent { .. }
            ) {}
        };
        tokio::time::timeout(Duration::from_secs(30), sent)
            .await
            .expect("the message was never sent");
        assert!(back.elapsed() < FIRST_RETRY, "{:?}", back.elapsed());
        watching.abort();
    }

    fn room(id: &str) -> OwnedRoomId {
        OwnedRoomId::try_from(id).unwrap()
    }

    #[test]
    fn the_wait_doubles_up_to_the_limit() {
        let secs = |failures| retry_delay(failures).as_secs();
        assert_eq!(secs(1), 2);
        assert_eq!(secs(2), 4);
        assert_eq!(secs(3), 8);
        assert_eq!(secs(4), 16);
        assert_eq!(secs(5), 30);
        assert_eq!(secs(50), 30);
        assert_eq!(secs(u32::MAX), 30);
    }

    #[test]
    fn no_failure_yet_waits_the_shortest_time() {
        assert_eq!(retry_delay(0), FIRST_RETRY);
    }

    #[test]
    fn failures_count_per_room_and_reset_after_a_send() {
        let (a, b) = (room("!a:example.org"), room("!b:example.org"));
        let mut failures = Failures::default();
        assert_eq!(failures.failed(&a), 1);
        assert_eq!(failures.failed(&a), 2);
        assert_eq!(failures.failed(&b), 1);
        failures.sent(&a);
        assert_eq!(failures.failed(&a), 1);
        assert_eq!(failures.failed(&b), 2);
    }

    #[test]
    fn failures_without_a_connection_do_not_count_once_it_is_back() {
        let (a, b) = (room("!a:example.org"), room("!b:example.org"));
        let mut failures = Failures::default();
        for _ in 0..5 {
            failures.failed(&a);
        }
        failures.failed(&b);
        failures.connected();
        assert_eq!(retry_delay(failures.failed(&a)), FIRST_RETRY);
        assert_eq!(retry_delay(failures.failed(&b)), FIRST_RETRY);
    }
}
