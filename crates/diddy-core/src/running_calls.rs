//! Finds the calls that were already running when Diddy started (#997).
//!
//! Who is in a call of the current format is in the sticky events of its room
//! (MSC4354). The SDK keeps those in memory only and counts on the server to
//! send them again when the sync starts over. It does not start over: it goes
//! on where it was when Diddy was closed, and then the server sends only what
//! is new. Until somebody in the call renewed their membership, up to 20
//! minutes later, the call was invisible and "Start call" began a second one.
//!
//! So this asks once after the start, over a connection of its own: first
//! which rooms have such events, past the SDK, then the SDK for only those. It
//! handles an answer as news about every room in it, and most have no call.
//!
//! Drop this once matrix-sdk stores the events or asks for them itself.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context as _, Result};
use futures_util::StreamExt as _;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::FeatureFlag;
use matrix_sdk::ruma::api::client::sync::sync_events::msc4186;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::presence::PresenceState;
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::{Client, RoomState};
use tokio::sync::watch;
use tracing::{debug, warn};

use crate::call::is_call_membership;

/// The sliding sync connection of these requests. The SDK's own, whose
/// position the server keeps, are left alone.
const CONNECTION: &str = "diddy-calls";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How a homeserver says in `/versions` that it has sticky events.
const STICKY_EVENTS_FEATURE: &str = "org.matrix.msc4354";
/// How long to wait after each failure in a row.
const RETRIES: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(2 * 60),
    Duration::from_secs(5 * 60),
];

/// How long to wait before asking again, after `failures` in a row. `None`
/// gives up while the connection stays as it is: by then most calls have made
/// themselves known.
fn retry_delay(failures: usize) -> Option<Duration> {
    RETRIES.get(failures.checked_sub(1)?).copied()
}

/// Whether a sticky event the server has may be a call membership the SDK
/// lacks. An encrypted one does not say what it is.
fn may_be_missing(event_type: &str, known: bool) -> bool {
    !known && (is_call_membership(event_type) || event_type == "m.room.encrypted")
}

/// Asks once `connected` says that the sync runs. The receiver has to be older
/// than the start of the sync.
///
/// After signing in no room is known yet, and nothing is asked: the first sync
/// has no position to go on from and brings the events itself.
pub(crate) async fn find(client: Client, connected: watch::Receiver<()>) {
    if let Some(rooms) = until_answered(connected, || ask(&client)).await {
        debug!(rooms, "asked for the calls that were already running");
    }
}

/// The answer to `question`, which is asked once `connected` changes and after
/// a failure again, see [`retry_delay`]. The sync counts as running from its
/// start, also without a connection. So when `connected` changes once more,
/// the question is asked at once, and the failures before that do not count.
/// `None` when the session is over.
async fn until_answered<T, F: Future<Output = Result<T>>>(
    mut connected: watch::Receiver<()>,
    question: impl Fn() -> F,
) -> Option<T> {
    connected.changed().await.ok()?;
    let mut failures = 0;
    loop {
        match question().await {
            Ok(answer) => return Some(answer),
            Err(err) => warn!("asking for the running calls failed: {err:#}"),
        }
        failures += 1;
        let delay = retry_delay(failures);
        tokio::select! {
            () = crate::tasks::time::sleep(delay.unwrap_or_default()), if delay.is_some() => {}
            back = connected.changed() => {
                back.ok()?;
                failures = 0;
            }
        }
    }
}

/// Returns how many rooms the SDK was told about.
async fn ask(client: &Client) -> Result<usize> {
    let features = client
        .unstable_features()
        .await
        .map_err(crate::tasks::error)?;
    if !features.contains(&FeatureFlag::from(STICKY_EVENTS_FEATURE)) {
        return Ok(0);
    }
    let rooms: Vec<OwnedRoomId> = client
        .joined_rooms()
        .iter()
        .filter(|room| !room.is_space())
        .map(|room| room.room_id().to_owned())
        .collect();
    if rooms.is_empty() {
        return Ok(0);
    }
    let rooms = rooms_with_missing_events(client, rooms).await?;
    if !rooms.is_empty() {
        let rooms: Vec<&RoomId> = rooms.iter().map(AsRef::as_ref).collect();
        hand_to_sdk(client, &rooms).await?;
    }
    Ok(rooms.len())
}

/// Past the SDK, like the bots' request: it does not see the answer.
async fn rooms_with_missing_events(
    client: &Client,
    rooms: Vec<OwnedRoomId>,
) -> Result<Vec<OwnedRoomId>> {
    let mut request = msc4186::Request::new();
    request.conn_id = Some(CONNECTION.to_owned());
    request.timeout = Some(Duration::ZERO);
    // Which does not show the user as offline, but leaves the presence alone.
    request.set_presence = PresenceState::Offline;
    request.room_subscriptions = rooms
        .into_iter()
        .map(|room| (room, subscription()))
        .collect();
    request.extensions.sticky_events = sticky_events();
    let response = client
        .send(request)
        .with_request_config(RequestConfig::short_retry().timeout(REQUEST_TIMEOUT))
        .await
        .map_err(crate::tasks::error)?;
    let rooms = response.extensions.sticky_events.rooms.into_iter();
    Ok(rooms
        .filter(|(room_id, sticky)| {
            // One we left in the meantime is nobody's business any more.
            let Some(room) = client
                .get_room(room_id)
                .filter(|room| room.state() == RoomState::Joined)
            else {
                return false;
            };
            let live = room.sticky_events().live();
            let known: HashSet<&str> = live.iter().map(|event| event.event_id.as_str()).collect();
            sticky.events.iter().any(|event| {
                let field = |name| event.get_field::<String>(name).ok().flatten();
                let known = field("event_id").is_some_and(|id| known.contains(id.as_str()));
                may_be_missing(&field("type").unwrap_or_default(), known)
            })
        })
        .map(|(room_id, _)| room_id)
        .collect())
}

/// One sync of just these rooms by the SDK, which decrypts the events and puts
/// them where [`matrix_sdk::Room::sticky_events`] has them. It asks for no
/// messages, so the timelines stay as they are.
async fn hand_to_sdk(client: &Client, rooms: &[&RoomId]) -> Result<()> {
    let sync = client
        .sliding_sync(CONNECTION)
        .map_err(crate::tasks::error)?
        .poll_timeout(Duration::ZERO)
        .network_timeout(REQUEST_TIMEOUT)
        .with_sticky_events_extension(sticky_events())
        .build()
        .await
        .map_err(crate::tasks::error)?;
    sync.add_room_subscriptions(rooms, Some(subscription()), false);
    let mut answers = std::pin::pin!(sync.sync());
    answers
        .next()
        .await
        .context("the sync ended")?
        .map_err(crate::tasks::error)?;
    Ok(())
}

/// The least one can ask of a room: no messages, and one event that never
/// changes. Without any `required_state` Ruma leaves the field out, and Synapse
/// refuses the whole request.
fn subscription() -> msc4186::request::RoomSubscription {
    let mut subscription = msc4186::request::RoomSubscription::default();
    subscription.required_state = vec![(StateEventType::RoomCreate, String::new())];
    subscription
}

fn sticky_events() -> msc4186::request::StickyEvents {
    let mut sticky_events = msc4186::request::StickyEvents::default();
    sticky_events.enabled = Some(true);
    sticky_events
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use tokio::time::{Instant, sleep_until};

    use super::*;

    /// When the question is asked, in seconds, until it is answered after
    /// `failures`. The connection is there from each of `connected` on.
    async fn asked(failures: usize, connected: &[u64]) -> Vec<u64> {
        let start = Instant::now();
        let asked = RefCell::new(Vec::new());
        let (sender, receiver) = watch::channel(());
        let question = || {
            asked.borrow_mut().push(start.elapsed().as_secs());
            let answered = asked.borrow().len() > failures;
            async move { answered.then_some(()).context("no connection") }
        };
        let connecting = async {
            for second in connected {
                sleep_until(start + Duration::from_secs(*second)).await;
                sender.send_replace(());
            }
        };
        let (answer, ()) = tokio::join!(until_answered(receiver, question), connecting);
        assert_eq!(answer, Some(()));
        asked.into_inner()
    }

    #[tokio::test(start_paused = true)]
    async fn asks_at_once_when_the_connection_is_back() {
        assert_eq!(asked(0, &[3]).await, [3]);
        // The connection stays: ever later.
        assert_eq!(asked(4, &[0]).await, [0, 5, 35, 155, 455]);
        assert_eq!(asked(2, &[0, 10]).await, [0, 5, 10]);
        // The waits start over.
        assert_eq!(asked(4, &[0, 10]).await, [0, 5, 10, 15, 45]);
        // It had given up by then.
        assert_eq!(asked(5, &[0, 1000]).await, [0, 5, 35, 155, 455, 1000]);
    }

    #[test]
    fn asks_again_a_few_times_and_ever_later() {
        assert_eq!(retry_delay(0), None);
        let delays: Vec<_> = (1..).map_while(retry_delay).collect();
        assert_eq!(delays, RETRIES);
        assert!(delays.is_sorted());
        // Nobody in a call lets more than 20 minutes pass without a new event.
        assert!(delays.iter().sum::<Duration>() < Duration::from_secs(20 * 60));
    }

    #[test]
    fn only_a_membership_the_sdk_lacks_is_worth_a_second_request() {
        for event_type in [
            "m.rtc.member",
            "org.matrix.msc4143.rtc.member",
            "m.room.encrypted",
        ] {
            assert!(may_be_missing(event_type, false));
            assert!(!may_be_missing(event_type, true));
        }
        assert!(!may_be_missing("m.room.message", false));
        assert!(!may_be_missing("", false));
    }
}
