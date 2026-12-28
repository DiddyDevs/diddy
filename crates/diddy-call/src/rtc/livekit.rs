//! The connections of a call to its media servers, over LiveKit's client: does what
//! [`diddy_rtc::port::Output`] says and reports [`LinkEvent`]s.
//!
//! Each connection has a task of its own ([`link`]). It alone reads LiveKit's events, subscribes
//! to streams and closes the connection. Everything else here only leaves a note for it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use diddy_rtc::media::{Demand, PublishOptions, StreamKind};
use diddy_rtc::port::{LinkEvent, LinkId, MediaKey, Token};
use futures_util::future::join_all;
use livekit::e2ee::key_provider::KeyProvider;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use super::roster;
use crate::ping;

pub(crate) mod frames;
mod link;
mod receiving;
mod rules;
mod sending;
mod sending_key;

pub use receiving::RemoteTrack;
pub use sending::{LocalTrack, PublishError};
// Until the microphone and the pictures are fed through it.
#[allow(unused_imports)]
pub use sending::TrackError;

use link::Link;
use sending::Sent;
use sending_key::SendingKeys;

/// How long [`LiveKit::close`] waits. A connection that is still being made takes longer if its
/// server does not answer; it then closes by itself.
const CLOSE_WITHIN: Duration = Duration::from_secs(5);

/// The media of one call. Dropping it closes everything as [`LiveKit::close`] does, without
/// waiting.
pub struct LiveKit {
    call: Arc<Call>,
}

struct Call {
    events: async_channel::Sender<(LinkId, LinkEvent)>,
    runtime: Handle,
    /// Of this call only, as single keys cannot be forgotten. All connections share it: each
    /// participant has another identity.
    keys: KeyProvider,
    links: Mutex<HashMap<LinkId, Arc<Link>>>,
    /// Of the connections, also of those that are being closed.
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// What was asked for, also of streams that are not there yet.
    demands: Mutex<HashMap<(String, StreamKind), Demand>>,
    sending: Mutex<SendingKeys>,
    /// What we publish.
    tracks: Mutex<HashMap<StreamKind, Arc<Sent>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl LiveKit {
    /// Called on the Tokio runtime that the connections are to run on. Of a stream that can be
    /// received now ([`LiveKit::remote_track`]), [`LinkEvent::Stream`] is reported once more.
    pub fn new(events: async_channel::Sender<(LinkId, LinkEvent)>) -> Self {
        Self {
            call: Arc::new(Call {
                events,
                runtime: Handle::current(),
                keys: KeyProvider::new(rules::key_options()),
                links: Mutex::default(),
                tasks: Mutex::default(),
                demands: Mutex::default(),
                sending: Mutex::default(),
                tracks: Mutex::default(),
            }),
        }
    }

    /// Returns at once, and reports [`LinkEvent::Connected`] or [`LinkEvent::Closed`].
    /// `encrypted`: whether the call is; what is not is then neither sent nor played.
    pub fn connect(&self, link: LinkId, token: Token, encrypted: bool) {
        // Only if somebody uses a name twice.
        self.disconnect(link);
        let new = Arc::new(Link::new(link, encrypted));
        lock(&self.call.links).insert(link, new.clone());
        let task = self
            .call
            .runtime
            .spawn(link::run(self.call.clone(), new, token));
        let mut tasks = lock(&self.call.tasks);
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// At any time. Nothing more is reported of the connection, and what came or went over it
    /// ends; it closes in the background.
    pub fn disconnect(&self, link: LinkId) {
        let link = lock(&self.call.links).remove(&link);
        if let Some(link) = link {
            link.stop();
            self.call.end_tracks(&link);
        }
    }

    /// Ends all connections and waits for that.
    pub async fn close(&self) {
        self.disconnect_all();
        let tasks = std::mem::take(&mut *lock(&self.call.tasks));
        if tokio::time::timeout(CLOSE_WITHIN, join_all(tasks))
            .await
            .is_err()
        {
            debug!("a connection to a media server takes long to close");
        }
    }

    fn disconnect_all(&self) {
        let links: Vec<_> = lock(&self.call.links).keys().copied().collect();
        for link in links {
            self.disconnect(link);
        }
    }

    /// What `identity` sends is encrypted with `key` where it says `index`, at all media servers.
    pub fn set_key(&self, identity: &str, index: u8, key: &MediaKey) {
        let identity = identity.to_owned().into();
        let index = i32::from(index);
        if !self.call.keys.set_key(&identity, index, key.0.clone()) {
            warn!("libwebrtc did not take a media key");
        }
    }

    /// What we send as `identity` is encrypted with our key `index` from now on, tracks to come
    /// as well.
    pub fn use_key(&self, identity: &str, index: u8) {
        self.call.use_key(identity, index);
    }

    /// Replaces the stream of this kind that we publish, wherever that is.
    pub async fn publish(
        &self,
        link: LinkId,
        options: &PublishOptions,
    ) -> Result<Arc<dyn LocalTrack>, PublishError> {
        let track = self.call.publish(link, options).await?;
        Ok(track)
    }

    pub async fn unpublish(&self, kind: StreamKind) {
        self.call.unpublish(kind).await;
    }

    /// `None` while it is not received: not there, not asked for, on its way, or not encrypted in
    /// an encrypted call.
    pub fn remote_track(&self, identity: &str, kind: StreamKind) -> Option<RemoteTrack> {
        lock(&self.call.links)
            .values()
            .find_map(|link| link.track(identity, kind))
    }

    /// Remembered for streams that come later. Until then microphones are received in full,
    /// cameras are paused, and the rest is not received.
    pub fn set_demand(&self, identity: &str, kind: StreamKind, demand: Demand) {
        let of = (identity.to_owned(), kind);
        if lock(&self.call.demands).insert(of, demand) != Some(demand) {
            for link in lock(&self.call.links).values() {
                link.demand_changed();
            }
        }
    }

    /// The ping in milliseconds. `None` if the server is not connected or nothing was measured
    /// yet.
    pub async fn round_trip(&self, link: LinkId) -> Option<u32> {
        let room = self.call.link(link)?.room()?;
        let stats = tokio::time::timeout(ping::TIMEOUT, room.get_stats())
            .await
            .ok()?
            .ok()?;
        ping::ping_ms(&[
            ping::round_trips(&stats.publisher_stats),
            ping::round_trips(&stats.subscriber_stats),
        ])
    }
}

impl Drop for LiveKit {
    fn drop(&mut self) {
        self.disconnect_all();
    }
}

impl Call {
    fn link(&self, id: LinkId) -> Option<Arc<Link>> {
        lock(&self.links).get(&id).cloned()
    }

    /// Unless another one took its name.
    fn forget_link(&self, link: &Arc<Link>) {
        let mut links = lock(&self.links);
        if links.get(&link.id).is_some_and(|it| Arc::ptr_eq(it, link)) {
            links.remove(&link.id);
        }
    }

    fn demand(&self, identity: &str, kind: StreamKind) -> Demand {
        lock(&self.demands)
            .get(&(identity.to_owned(), kind))
            .copied()
            .unwrap_or_else(|| rules::first_demand(kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: LinkId = LinkId(1);

    fn token(url: String) -> Token {
        Token {
            url,
            jwt: "e30.e30.c2ln".into(),
        }
    }

    async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(30), future)
            .await
            .unwrap_or_else(|_| panic!("{what} takes too long"))
    }

    /// An address where nothing listens.
    async fn nowhere() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("ws://{}", listener.local_addr().unwrap())
    }

    #[tokio::test]
    async fn a_server_that_is_not_there_closes_the_connection() {
        let (sender, events) = async_channel::unbounded();
        let calls = LiveKit::new(sender);
        calls.connect(LINK, token(nowhere().await), true);
        let (link, event) = soon("giving up", events.recv()).await.unwrap();
        assert_eq!(link, LINK);
        assert!(
            matches!(event, LinkEvent::Closed { refused: false, .. }),
            "{event:?}"
        );
        soon("closing", calls.close()).await;
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn a_connection_can_be_ended_while_it_is_made() {
        let (sender, events) = async_channel::unbounded();
        let calls = LiveKit::new(sender);
        calls.connect(LINK, token(nowhere().await), true);
        calls.disconnect(LINK);
        soon("closing", calls.close()).await;
        assert!(events.is_empty(), "nobody asks for it any more");
        assert!(lock(&calls.call.links).is_empty());
        assert_eq!(Arc::strong_count(&calls.call), 1, "a task goes on");
    }

    #[tokio::test]
    async fn without_a_connection_there_is_nothing_to_publish_on() {
        let calls = LiveKit::new(async_channel::unbounded().0);
        let options = PublishOptions::audio(StreamKind::Microphone);
        let error = calls.publish(LINK, &options).await.err();
        assert_eq!(error, Some(PublishError::NotConnected));
        calls.unpublish(StreamKind::Microphone).await;
        assert_eq!(calls.round_trip(LINK).await, None);
        assert!(calls.remote_track("mia", StreamKind::Microphone).is_none());
    }

    #[tokio::test]
    async fn demand_is_remembered_for_streams_to_come() {
        let calls = LiveKit::new(async_channel::unbounded().0);
        let demand = |kind| calls.call.demand("mia", kind);
        assert_eq!(demand(StreamKind::Microphone), Demand::Full);
        assert_eq!(demand(StreamKind::Camera), Demand::Paused);
        calls.set_demand("mia", StreamKind::Camera, Demand::Full);
        calls.set_demand("mia", StreamKind::Microphone, Demand::Off);
        assert_eq!(demand(StreamKind::Camera), Demand::Full);
        assert_eq!(demand(StreamKind::Microphone), Demand::Off);
        let other = calls.call.demand("tom", StreamKind::Camera);
        assert_eq!(other, Demand::Paused);
    }
}
