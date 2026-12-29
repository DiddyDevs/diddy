//! A call with LiveKit's native client, as the rest of Diddy uses it.

use std::sync::Arc;
use std::time::Duration;

use diddy_rtc::media::{Demand, PublishOptions, StreamKind};
use diddy_rtc::port::{LinkEvent, LinkId, MediaKey, Token};
use diddy_rtc::session::Config;
use diddy_rtc::view::{CallStatus, Participant, Stream};
use matrix_sdk::Room;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::call::{self, JoinError, Media, View};
use super::livekit::{LiveKit, LocalTrack, PublishError, RemoteTrack};
use super::matrix::KeyTrust;
use super::streams::Streams;

/// How long to wait before publishing again on a connection that did not take it.
const TRY_AGAIN: Duration = Duration::from_secs(2);

impl Media for LiveKit {
    fn connect(&self, link: LinkId, token: Token, encrypted: bool) {
        Self::connect(self, link, token, encrypted);
    }

    fn disconnect(&self, link: LinkId) {
        Self::disconnect(self, link);
    }

    fn set_key(&self, identity: &str, index: u8, key: &MediaKey) {
        Self::set_key(self, identity, index, key);
    }

    fn use_key(&self, identity: &str, index: u8) {
        Self::use_key(self, identity, index);
    }

    fn set_demand(&self, identity: &str, kind: StreamKind, demand: Demand) {
        Self::set_demand(self, identity, kind, demand);
    }
}

/// A call that we are in.
pub struct Call {
    call: call::Call<LiveKit>,
    published: Arc<Streams>,
    /// Follows our connection: what we send goes on where we are connected next.
    mover: JoinHandle<()>,
}

impl Call {
    /// See [`call::Call::join`].
    pub async fn join(room: &Room, trust: KeyTrust, config: Config) -> Result<Self, JoinError> {
        let (sender, link_events) = async_channel::unbounded::<(LinkId, LinkEvent)>();
        let media = Arc::new(LiveKit::new(sender));
        let call = call::Call::join(room, trust, media.clone(), link_events, config).await?;
        let published = Arc::default();
        let mover = tokio::spawn(move_along(media, Arc::clone(&published), call.views()));
        Ok(Self {
            call,
            published,
            mover,
        })
    }

    /// Publishes a stream, instead of the one of the same kind that there may be. It goes on by
    /// itself when the connection is lost and made anew.
    pub async fn publish(
        &self,
        options: PublishOptions,
    ) -> Result<Arc<dyn LocalTrack>, PublishError> {
        self.published
            .publish(
                self.call.media.as_ref(),
                || self.call.view().publish_on,
                options,
            )
            .await
    }

    pub async fn unpublish(&self, kind: StreamKind) {
        self.published
            .unpublish(self.call.media.as_ref(), kind)
            .await;
    }

    pub fn remote_track(&self, member_id: &str, kind: StreamKind) -> Option<RemoteTrack> {
        let view = self.call.view();
        let identities = view.identities.get(member_id)?;
        identities
            .iter()
            .find_map(|identity| self.call.media.remote_track(identity, kind))
    }

    /// Everybody in the call with what they send, we first.
    pub fn participants(&self) -> Vec<Participant> {
        let mut all = self.call.view().participants.clone();
        if let Some(ours) = all.iter_mut().find(|it| it.is_local) {
            ours.streams = self
                .published
                .muted()
                .into_iter()
                .map(|(kind, muted)| Stream { kind, muted })
                .collect();
        }
        all
    }

    pub fn status(&self) -> CallStatus {
        self.call.view().status.clone()
    }

    /// The ping to our media server in milliseconds.
    pub fn round_trip(&self) -> impl Future<Output = Option<u32>> + Send + 'static {
        let (media, link) = (self.call.media.clone(), self.call.view().publish_on);
        async move { media.round_trip(link?).await }
    }

    /// Closes the connections at once, and waits until we are out of the room's call.
    pub async fn leave(&self) {
        self.mover.abort();
        self.call.leave().await;
        self.call.media.close().await;
    }
}

impl std::ops::Deref for Call {
    type Target = call::Call<LiveKit>;

    fn deref(&self) -> &Self::Target {
        &self.call
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.mover.abort();
    }
}

/// Publishes our streams again on each new connection.
async fn move_along(
    media: Arc<LiveKit>,
    published: Arc<Streams>,
    mut views: watch::Receiver<Arc<View>>,
) {
    loop {
        views.borrow_and_update();
        let failed = !published
            .move_all(media.as_ref(), || views.borrow().publish_on)
            .await;
        tokio::select! {
            changed = views.changed() => if changed.is_err() {
                return;
            },
            () = tokio::time::sleep(TRY_AGAIN), if failed => {}
        }
    }
}
