//! Drives one [`Session`]: a task owns it, tells it what happens and does what it says. The same
//! for LiveKit's native client and the browser's, which only differ in their [`Media`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use diddy_rtc::media::{Demand, StreamKind};
use diddy_rtc::members::Format;
use diddy_rtc::port::{
    Denied, Failure, Input, LinkEvent, LinkId, MediaKey, Now, Output, Reply, Request, RequestId,
    Token, Wish, WishId,
};
use diddy_rtc::session::{Config, Session};
use diddy_rtc::view::{CallEvent, CallStatus, EndReason, Participant};
use matrix_sdk::executor::spawn;
use matrix_sdk::sleep::sleep;
use matrix_sdk::timeout::timeout;
use matrix_sdk::{Room, SendOutsideWasm, SyncOutsideWasm};
use tokio::sync::{broadcast, oneshot, watch};
use tracing::{debug, info};
use web_time::{Instant, SystemTime, UNIX_EPOCH};

use super::matrix::{KeyTrust, Listener, Matrix};

/// Every request is answered, if only with this: the session counts on it.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// Events that a slow reader may fall behind.
const EVENTS_KEPT: usize = 256;

/// What a session asks of the media servers' client. Reports come back over the channel that
/// goes with it, see [`Call::join`].
pub trait Media: SendOutsideWasm + SyncOutsideWasm + 'static {
    fn connect(&self, link: LinkId, token: Token, encrypted: bool);
    fn disconnect(&self, link: LinkId);
    fn set_key(&self, identity: &str, index: u8, key: &MediaKey);
    fn use_key(&self, identity: &str, index: u8);
    fn set_demand(&self, identity: &str, kind: StreamKind, demand: Demand);
}

/// The call as it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub status: CallStatus,
    /// We come first. What we send ourselves is not listed.
    pub participants: Vec<Participant>,
    /// Where our own streams belong.
    pub publish_on: Option<LinkId>,
    /// The names of members on the media servers.
    pub identities: HashMap<String, Vec<String>>,
    /// Goes up when a stream comes, changes or can be received by now.
    pub streams_changed: u64,
}

enum Command {
    Wish(Wish, oneshot::Sender<Result<(), Denied>>),
    Demand(String, StreamKind, Demand),
    Leave,
}

/// A call that we are in. Dropping it leaves the call as [`Call::leave`] does, without waiting.
pub struct Call<M> {
    pub media: Arc<M>,
    member_id: String,
    encrypted: bool,
    commands: async_channel::Sender<Command>,
    view: watch::Receiver<Arc<View>>,
    events: broadcast::Sender<CallEvent>,
    /// Has what happened while we joined, for whoever listens first.
    first_events: Mutex<Option<broadcast::Receiver<CallEvent>>>,
}

impl<M: Media> Call<M> {
    /// Joins the call of `room`, and returns once our sound and pictures may go out. `config`
    /// makes the rest of what a session needs from the room. Dropping the future leaves again.
    pub async fn join(
        room: &Room,
        trust: KeyTrust,
        media: Arc<M>,
        link_events: async_channel::Receiver<(LinkId, LinkEvent)>,
        config: Config,
    ) -> Result<Self, JoinError> {
        let matrix = Matrix::new(room.clone(), trust);
        // Before anything is sent, as nothing is replayed.
        let (listener, picture) = matrix
            .listen(config.format == Format::Sticky)
            .await
            .map_err(|error| JoinError::Room(error.to_string()))?;
        let clock = Clock(Instant::now());
        let (session, outputs) = Session::new(config, picture, clock.now());
        let (commands, commands_rx) = async_channel::unbounded();
        let (events, first_events) = broadcast::channel(EVENTS_KEPT);
        let mut driver = Driver {
            view: watch::Sender::new(Arc::new(look(&session, None, 0))),
            matrix,
            media: media.clone(),
            clock,
            answers: async_channel::unbounded(),
            events: events.clone(),
            wishes: HashMap::new(),
            wished: 0,
            demands: HashMap::new(),
            publish_on: None,
            streams_changed: 0,
            session,
        };
        let call = Self {
            media,
            member_id: driver.session.member_id().to_owned(),
            encrypted: driver.session.is_encrypted(),
            commands,
            view: driver.view.subscribe(),
            events,
            first_events: Mutex::new(Some(first_events)),
        };
        driver.perform(outputs);
        spawn(driver.run(listener, link_events, commands_rx));

        let mut view = call.view.clone();
        let ready = view.wait_for(|view| {
            view.publish_on.is_some() || matches!(view.status, CallStatus::Ended(_))
        });
        let status = match ready.await {
            Ok(view) => view.status.clone(),
            Err(_) => CallStatus::Ended(EndReason::ConnectionLost),
        };
        match status {
            CallStatus::Ended(reason) => Err(JoinError::Ended(reason)),
            _ => Ok(call),
        }
    }

    pub fn member_id(&self) -> &str {
        &self.member_id
    }

    /// Whether sound and pictures are encrypted.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    pub fn view(&self) -> Arc<View> {
        self.view.borrow().clone()
    }

    /// Closed once we are out of the call.
    pub fn views(&self) -> watch::Receiver<Arc<View>> {
        self.view.clone()
    }

    pub fn events(&self) -> broadcast::Receiver<CallEvent> {
        let mut first = self
            .first_events
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        first.take().unwrap_or_else(|| self.events.subscribe())
    }

    pub async fn wish(&self, wish: Wish) -> Result<(), Denied> {
        let (reply, answer) = oneshot::channel();
        let sent = self.commands.send(Command::Wish(wish, reply)).await;
        if sent.is_err() {
            return Err(Denied::NotInCall);
        }
        answer.await.unwrap_or(Err(Denied::NotInCall))
    }

    /// How much of a member's stream we want, also of one that comes later.
    pub fn set_demand(&self, member_id: &str, kind: StreamKind, demand: Demand) {
        let command = Command::Demand(member_id.to_owned(), kind, demand);
        // Fails when the call is over, which ends all demand.
        let _ = self.commands.try_send(command);
    }

    /// Leaves, and waits until the room has us out of the call or cannot be told so.
    pub async fn leave(&self) {
        let _ = self.commands.send(Command::Leave).await;
        let mut view = self.view.clone();
        while view.changed().await.is_ok() {}
    }
}

/// Why a call could not be joined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinError {
    /// The room could not be read.
    Room(String),
    Ended(EndReason),
}

#[derive(Clone, Copy)]
struct Clock(Instant);

impl Clock {
    fn now(self) -> Now {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let millis = since.map_or(0, |since| since.as_millis());
        Now {
            running: self.0.elapsed(),
            wall_ms: u64::try_from(millis).unwrap_or(u64::MAX),
        }
    }
}

type Answer = (RequestId, Result<Reply, Failure>);

struct Driver<M> {
    session: Session,
    matrix: Matrix,
    media: Arc<M>,
    clock: Clock,
    answers: (
        async_channel::Sender<Answer>,
        async_channel::Receiver<Answer>,
    ),
    view: watch::Sender<Arc<View>>,
    events: broadcast::Sender<CallEvent>,
    wishes: HashMap<WishId, oneshot::Sender<Result<(), Denied>>>,
    wished: u32,
    /// By member and stream, with the names it was passed on for.
    demands: HashMap<(String, StreamKind), (Demand, Vec<String>)>,
    publish_on: Option<LinkId>,
    streams_changed: u64,
}

impl<M: Media> Driver<M> {
    async fn run(
        mut self,
        listener: Listener,
        links: async_channel::Receiver<(LinkId, LinkEvent)>,
        commands: async_channel::Receiver<Command>,
    ) {
        let mut asked_to_leave = false;
        while !self.session.is_over() {
            let wake = self.session.wake_at();
            let wait = wake.map(|at| at.saturating_sub(self.clock.now().running));
            tokio::select! {
                Ok(input) = listener.inputs.recv() => self.tell(input),
                Ok((id, result)) = self.answers.1.recv() => self.tell(Input::Answer(id, result)),
                Ok((link, event)) = links.recv() => {
                    if matches!(event, LinkEvent::Stream { .. } | LinkEvent::StreamGone { .. }) {
                        self.streams_changed += 1;
                    }
                    self.tell(Input::Link(link, event));
                }
                command = commands.recv(), if !asked_to_leave => match command {
                    Ok(Command::Wish(wish, reply)) => {
                        self.wished += 1;
                        let id = WishId(self.wished);
                        self.wishes.insert(id, reply);
                        self.tell(Input::Wish(id, wish));
                    }
                    Ok(Command::Demand(member, kind, demand)) => {
                        // Only session inputs can change the names of other members.
                        let mut known = Vec::new();
                        forward(self.session.identities_of(&member), &mut known, |identity| {
                            self.media.set_demand(identity, kind, demand);
                        });
                        self.demands.insert((member, kind), (demand, known));
                    }
                    // Whoever dropped the call wants out of it as well.
                    Ok(Command::Leave) | Err(_) => {
                        asked_to_leave = true;
                        self.tell(Input::Leave);
                    }
                },
                () = sleep(wait.unwrap_or(ANSWER_WITHIN)) => self.tell(Input::Time),
            }
        }
        info!("the call is over: {:?}", self.session.status());
    }

    fn tell(&mut self, input: Input) {
        let outputs = self.session.handle(self.clock.now(), input);
        self.perform(outputs);
        self.pass_demands_on();
        let view = look(&self.session, self.publish_on, self.streams_changed);
        self.view.send_if_modified(|current| {
            let changed = **current != view;
            if changed {
                *current = Arc::new(view);
            }
            changed
        });
    }

    fn perform(&mut self, outputs: Vec<Output>) {
        for output in outputs {
            match output {
                Output::Ask(id, request) => self.ask(id, request),
                Output::Connect {
                    link,
                    token,
                    encrypted,
                } => {
                    info!("connecting to the media server {}", token.url);
                    self.media.connect(link, token, encrypted);
                }
                Output::Disconnect { link } => {
                    if self.publish_on == Some(link) {
                        self.publish_on = None;
                    }
                    self.media.disconnect(link);
                }
                Output::SetKey {
                    identity,
                    index,
                    key,
                } => self.media.set_key(&identity, index, &key),
                Output::UseKey { identity, index } => self.media.use_key(&identity, index),
                Output::PublishOn { link } => self.publish_on = Some(link),
                Output::Granted(id) => self.settle(id, Ok(())),
                Output::Denied(id, why) => self.settle(id, Err(why)),
                Output::Tell(event) => {
                    // Fails while nobody listens.
                    let _ = self.events.send(event);
                }
            }
        }
    }

    /// Each request runs on a task of its own, so that none waits for another.
    fn ask(&self, id: RequestId, request: Request) {
        let (matrix, answers) = (self.matrix.clone(), self.answers.0.clone());
        let name = name_of(&request);
        spawn(async move {
            let began = Instant::now();
            let result = timeout(matrix.run(request), ANSWER_WITHIN).await;
            let result = result
                .unwrap_or_else(|_| Err(Failure::Unreachable("no answer in time".to_owned())));
            let took = began.elapsed().as_millis();
            match &result {
                Ok(_) => debug!("{name} took {took} ms"),
                Err(why) => debug!("{name} failed after {took} ms: {why:?}"),
            }
            let _ = answers.send((id, result)).await;
        });
    }

    fn settle(&mut self, id: WishId, result: Result<(), Denied>) {
        if let Some(reply) = self.wishes.remove(&id) {
            let _ = reply.send(result);
        }
    }

    /// A member may get another name on the media servers, or come only now.
    fn pass_demands_on(&mut self) {
        for ((member, kind), (demand, known)) in &mut self.demands {
            forward(self.session.identities_of(member), known, |identity| {
                self.media.set_demand(identity, *kind, *demand);
            });
        }
    }
}

fn forward(identities: &[String], known: &mut Vec<String>, mut send: impl FnMut(&str)) {
    for identity in identities {
        if !known.contains(identity) {
            send(identity);
            known.push(identity.clone());
        }
    }
}

fn look(session: &Session, publish_on: Option<LinkId>, streams_changed: u64) -> View {
    let participants = session.participants();
    View {
        status: session.status(),
        identities: participants
            .iter()
            .filter(|it| !it.is_local)
            .map(|it| {
                (
                    it.member_id.clone(),
                    session.identities_of(&it.member_id).to_vec(),
                )
            })
            .collect(),
        participants,
        publish_on,
        streams_changed,
    }
}

/// For the log, without what is in it.
fn name_of(request: &Request) -> &'static str {
    match request {
        Request::Send(_) => "sending an event of the call",
        Request::Schedule { .. } => "scheduling our leave",
        Request::Restart { .. } => "putting our leave off",
        Request::SendNow { .. } => "leaving",
        Request::Cancel { .. } => "cancelling a scheduled leave",
        Request::Redact { .. } => "taking an event back",
        Request::SendKey { .. } => "sending our media key",
        Request::Token(_) => "getting a token for a media server",
        Request::Transports => "asking for media servers",
        Request::Hands { .. } => "asking for raised hands",
    }
}

#[test]
fn pending_demand_reaches_each_new_name_once() {
    let mut known = Vec::new();
    let mut sent = Vec::new();
    let mut send = |id: &str| sent.push(id.to_owned());
    forward(&[], &mut known, &mut send);
    forward(&["a".into(), "a".into()], &mut known, &mut send);
    forward(&["a".into(), "b".into()], &mut known, &mut send);
    assert_eq!(sent, ["a", "b"]);
}
