//! One connection to a media server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use diddy_rtc::media::{Demand, StreamKind};
use diddy_rtc::port::{LinkEvent, LinkId, Token};
use livekit::participant::Participant;
use livekit::publication::RemoteTrackPublication;
use livekit::rtc_engine::EngineError;
use livekit::track::TrackDimension;
use livekit::{Room, RoomError, RoomEvent};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{Notify, watch};
use tracing::{debug, info, warn};

use super::receiving::{Received, RemoteTrack};
use super::roster::{self, Offer, Roster};
use super::{Call, lock, rules};

/// How often to try to connect before giving up, unless the server says no.
const ATTEMPTS: u32 = 3;
const BETWEEN_ATTEMPTS: Duration = Duration::from_secs(1);

pub struct Link {
    pub id: LinkId,
    /// Whether the call is. Decided before connecting, and never changed.
    pub encrypted: bool,
    stop: watch::Sender<bool>,
    room: OnceLock<Arc<Room>>,
    /// By the server's name for the track.
    received: Mutex<HashMap<String, Received>>,
    demand_changed: Notify,
}

impl Link {
    pub fn new(id: LinkId, encrypted: bool) -> Self {
        Self {
            id,
            encrypted,
            stop: watch::Sender::new(false),
            room: OnceLock::new(),
            received: Mutex::default(),
            demand_changed: Notify::new(),
        }
    }

    /// `None` until connected.
    pub fn room(&self) -> Option<Arc<Room>> {
        self.room.get().cloned()
    }

    /// Nothing is reported or received from now on. The task closes the connection.
    pub fn stop(&self) {
        self.stop.send_replace(true);
        lock(&self.received).clear();
    }

    fn is_stopped(&self) -> bool {
        *self.stop.borrow()
    }

    async fn stopped(&self) {
        // The sender is ours, so it cannot fail.
        let _ = self.stop.subscribe().wait_for(|stop| *stop).await;
    }

    pub fn track(&self, identity: &str, kind: StreamKind) -> Option<RemoteTrack> {
        lock(&self.received)
            .values()
            .find(|received| received.identity == identity && received.kind == kind)
            .map(Received::track)
    }

    pub fn demand_changed(&self) {
        self.demand_changed.notify_one();
    }
}

type Connection = (Room, UnboundedReceiver<RoomEvent>);

/// Runs a connection until it is over, and reports what happens there.
pub(super) async fn run(call: Arc<Call>, link: Arc<Link>, token: Token) {
    match connect(&call, &link, &token).await {
        Ok(Some((room, events))) => {
            let room = Arc::new(room);
            check_identity(&room, &token);
            // The token is of no use any more.
            drop(token);
            let closed = if link.is_stopped() {
                None
            } else {
                let _ = link.room.set(room.clone());
                let watch = Watch {
                    call: &call,
                    link: &link,
                    room: &room,
                    reported: Roster::new(),
                    asked: HashMap::new(),
                };
                watch.run(events).await
            };
            call.end_tracks(&link);
            lock(&link.received).clear();
            if let Some(closed) = closed {
                tell(&call, &link, closed).await;
            }
            // Fails if LiveKit has closed it itself.
            let _ = room.close().await;
        }
        Ok(None) => {}
        Err(closed) => tell(&call, &link, closed).await,
    }
    call.forget_link(&link);
    debug!("the connection {:?} is gone", link.id);
}

/// `None` if it is not wanted any more.
///
/// A connection that is being made cannot simply be dropped: LiveKit would keep its socket open,
/// and us in the call for everybody else. So it is finished, and the caller closes it.
async fn connect(call: &Call, link: &Link, token: &Token) -> Result<Option<Connection>, LinkEvent> {
    let mut attempt = 1;
    loop {
        if link.is_stopped() {
            return Ok(None);
        }
        let options = rules::room_options(link.encrypted.then(|| call.keys.clone()));
        let error = match Room::connect(&token.url, &token.jwt, options).await {
            Ok(connection) => return Ok(Some(connection)),
            Err(RoomError::Engine(EngineError::Signal(error))) => error.to_string(),
            Err(error) => error.to_string(),
        };
        let why = rules::short(&error);
        warn!("connecting to the media server failed ({attempt}/{ATTEMPTS}): {why}");
        if attempt == ATTEMPTS || !rules::worth_another_try(&error) {
            return Err(LinkEvent::Closed {
                refused: rules::answered(&error),
                why,
            });
        }
        attempt += 1;
        tokio::select! {
            () = link.stopped() => {}
            () = tokio::time::sleep(BETWEEN_ATTEMPTS) => {}
        }
    }
}

/// Others find us by the identity in the token, and our key is set for it.
fn check_identity(room: &Room, token: &Token) {
    let identity = room.local_participant().identity();
    if rules::subject(&token.jwt).is_some_and(|subject| subject != identity.as_str()) {
        warn!("the media server gave us another identity than the token");
    }
}

async fn tell(call: &Call, link: &Link, event: LinkEvent) {
    tokio::select! {
        biased;
        () = link.stopped() => {}
        // Fails if nobody listens any more, who then does not need it.
        _ = call.events.send((link.id, event)) => {}
    }
}

/// Follows a connection that is up.
struct Watch<'a> {
    call: &'a Call,
    link: &'a Arc<Link>,
    room: &'a Room,
    reported: Roster,
    /// What the server was last asked for, by its name for the track.
    asked: HashMap<String, Demand>,
}

impl Watch<'_> {
    /// Until it is over; with what to report then, if it ended by itself.
    async fn run(mut self, mut events: UnboundedReceiver<RoomEvent>) -> Option<LinkEvent> {
        loop {
            tokio::select! {
                biased;
                () = self.link.stopped() => return None,
                event = events.recv() => match event {
                    Some(RoomEvent::Disconnected { reason }) => {
                        info!("the media server is gone: {reason:?}");
                        return Some(LinkEvent::Closed {
                            refused: rules::turned_away(reason),
                            why: format!("{reason:?}"),
                        });
                    }
                    Some(event) => self.on_event(event).await,
                    None => {
                        return Some(LinkEvent::Closed {
                            refused: false,
                            why: "the connection ended".into(),
                        });
                    }
                },
                () = self.link.demand_changed.notified() => self.update().await,
            }
        }
    }

    async fn tell(&self, event: LinkEvent) {
        tell(self.call, self.link, event).await;
    }

    async fn on_event(&mut self, event: RoomEvent) {
        match event {
            RoomEvent::Connected { .. } => {
                let me = self.room.local_participant();
                self.tell(LinkEvent::Connected {
                    identity: me.identity().to_string(),
                    can_publish: me.permission().is_none_or(|may| may.can_publish),
                })
                .await;
                self.update().await;
            }
            RoomEvent::Reconnecting => self.tell(LinkEvent::Reconnecting).await,
            RoomEvent::Reconnected => {
                self.update().await;
                self.tell(LinkEvent::Reconnected).await;
            }
            RoomEvent::TrackSubscribed {
                track,
                publication,
                participant,
            } => {
                let name = publication.sid().to_string();
                self.asked.remove(&name);
                // Not what the server says of it now, but whether it is being decrypted.
                let decrypted = self
                    .room
                    .e2ee_manager()
                    .frame_cryptors()
                    .contains_key(&(participant.identity(), publication.sid()));
                let kind = rules::kind_of(publication.source(), publication.kind());
                let identity = participant.identity().to_string();
                if let Some(kind) = kind
                    && rules::may_receive(self.link.encrypted, decrypted)
                {
                    let received = Received::new(identity.clone(), kind, track);
                    lock(&self.link.received).insert(name.clone(), received);
                }
                self.update().await;
                // Reported before, but only now can it be had.
                if let Some(kind) = kind
                    && let Some(offer) = self.reported.get(&identity).and_then(|it| it.get(&kind))
                    && offer.track == name
                {
                    self.tell(roster::stream_event(&identity, kind, offer))
                        .await;
                }
            }
            RoomEvent::TrackUnsubscribed { publication, .. } => {
                let name = publication.sid().to_string();
                self.asked.remove(&name);
                lock(&self.link.received).remove(&name);
                self.update().await;
            }
            RoomEvent::TrackSubscriptionFailed {
                participant,
                track_sid,
                error,
            } => {
                debug!("subscribing to {track_sid} failed: {error}");
                // To be asked for again.
                if let Some(publication) = participant.get_track_publication(&track_sid) {
                    publication.set_subscribed(false);
                }
                self.update().await;
            }
            RoomEvent::ParticipantConnected(_)
            | RoomEvent::ParticipantDisconnected(_)
            | RoomEvent::ParticipantsUpdated { .. }
            | RoomEvent::TrackPublished { .. }
            | RoomEvent::TrackUnpublished { .. }
            | RoomEvent::TrackMuted { .. }
            | RoomEvent::TrackUnmuted { .. } => self.update().await,
            RoomEvent::LocalTrackPublished {
                publication, track, ..
            }
            | RoomEvent::LocalTrackRepublished {
                publication, track, ..
            } => self.call.published(self.room, &track, &publication).await,
            RoomEvent::ActiveSpeakersChanged { .. } => self.speaking().await,
            RoomEvent::E2eeStateChanged { participant, state } => {
                let Some(problem) = rules::decrypting(state) else {
                    return;
                };
                match participant {
                    Participant::Remote(participant) => {
                        self.tell(LinkEvent::Decrypting {
                            identity: participant.identity().to_string(),
                            problem,
                        })
                        .await;
                    }
                    Participant::Local(_) => {
                        if let Some(problem) = problem {
                            // The frame gets dropped before transmission.
                            warn!("our own media cannot be encrypted: {problem:?}");
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// The event only names those whose speaking changed.
    async fn speaking(&self) {
        let me = Participant::Local(self.room.local_participant());
        let others = self.room.remote_participants().into_values();
        let everybody = std::iter::once(me)
            .chain(others.map(Participant::Remote))
            .map(|it| {
                (
                    it.identity().to_string(),
                    it.is_speaking(),
                    it.audio_level(),
                )
            })
            .collect();
        self.tell(LinkEvent::Speaking(roster::speaking(everybody)))
            .await;
    }

    /// Reports what is different in the room, and subscribes to what is wanted of it.
    async fn update(&mut self) {
        let mut now = Roster::new();
        for (identity, participant) in self.room.remote_participants() {
            let identity = identity.to_string();
            let publications = participant.track_publications();
            let offers = publications
                .values()
                .filter_map(|publication| {
                    let kind = rules::kind_of(publication.source(), publication.kind())?;
                    let offer = Offer {
                        track: publication.sid().to_string(),
                        muted: publication.is_muted(),
                        encrypted: publication.encryption_type()
                            != livekit::e2ee::EncryptionType::None,
                    };
                    Some((kind, offer))
                })
                .collect();
            let streams = roster::choose(self.reported.get(&identity), offers);
            for publication in publications.values() {
                let name = publication.sid().to_string();
                let stream = streams.iter().find(|(_, offer)| offer.track == name);
                let demand = match stream {
                    Some((kind, offer))
                        if rules::may_receive(self.link.encrypted, offer.encrypted) =>
                    {
                        self.call.demand(&identity, *kind)
                    }
                    _ => Demand::Off,
                };
                let kind = stream.map(|(kind, _)| *kind);
                self.subscribe(name, publication, kind, demand);
            }
            now.insert(identity, streams);
        }
        self.asked.retain(|name, _| {
            now.values()
                .flat_map(|streams| streams.values())
                .any(|offer| offer.track == *name)
        });
        for event in roster::changes(&self.reported, &now) {
            self.tell(event).await;
        }
        self.reported = now;
    }

    fn subscribe(
        &mut self,
        name: String,
        publication: &RemoteTrackPublication,
        kind: Option<StreamKind>,
        demand: Demand,
    ) {
        let wanted = demand != Demand::Off;
        if publication.is_desired() != wanted {
            publication.set_subscribed(wanted);
        }
        let Some(kind) = kind.filter(|_| wanted) else {
            self.asked.remove(&name);
            return;
        };
        // Until the track is here, LiveKit would not pass it on.
        if !publication.is_subscribed() || self.asked.get(&name) == Some(&demand) {
            return;
        }
        let quality = rules::quality(kind, demand);
        publication.set_enabled(quality.enabled);
        if let Some((width, height)) = quality.size {
            publication.update_video_dimensions(TrackDimension(width, height));
        }
        self.asked.insert(name, demand);
    }
}
