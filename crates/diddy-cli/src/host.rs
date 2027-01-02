//! The process that has the profile, seen from the commands: it runs what the front ends ask for,
//! whether it is the desktop app or a process without a window ([`background`]).

pub mod background;
pub mod life;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use diddy_core::automation::{NewPost, PostKind};
use diddy_core::{Core, CoreEvent, EncryptionStatus, SessionState, SyncState};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::sync::watch;

use crate::command::{self, Context};
use crate::events::{Event, EventKind, Events, Filter};
use crate::failure::{Code, Failure, Outcome};
use crate::wire::{Ask, Hello, MAX_LINE, Reply, Request, Say};

/// How long a command waits for the account to be signed in and its rooms to be there.
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the first sync may take before a command makes do with the rooms known from before.
const SYNC_TIMEOUT: Duration = Duration::from_secs(20);

/// Who has the accounts.
pub trait Owner: Send + Sync + 'static {
    fn is_desktop(&self) -> bool;

    /// The running accounts, the one on screen or used by default first.
    fn cores(&self) -> BoxFuture<'_, Vec<Core>>;

    /// Runs another saved account as well.
    fn open(&self, account_id: String) -> BoxFuture<'_, Outcome<Core>>;

    /// Has the desktop app do something; `NeedsDesktop` where there is none.
    fn on_desktop(&self, command: &'static str, input: Value) -> BoxFuture<'_, Outcome>;

    /// Asks the process to end. `false`: it is the user's to close.
    fn stop(&self) -> bool;
}

/// What an account's events have told of it.
#[derive(Clone, Debug, Default)]
pub struct AccountState {
    pub session: Option<SessionState>,
    pub sync: Option<SyncState>,
    pub encryption: Option<EncryptionStatus>,
    /// The list of rooms has been there since the sign-in.
    pub has_rooms: bool,
}

impl AccountState {
    fn is_signed_in(&self) -> bool {
        matches!(self.session, Some(SessionState::LoggedIn { .. }))
    }

    /// Takes over what an event says.
    fn observe(&mut self, event: &CoreEvent) {
        match event {
            CoreEvent::Session(session) => {
                self.session = Some(session.clone());
                if !self.is_signed_in() {
                    self.has_rooms = false;
                    self.sync = None;
                }
            }
            CoreEvent::Sync(sync) => self.sync = Some(sync.clone()),
            CoreEvent::Encryption(status) => self.encryption = Some(*status),
            CoreEvent::Rooms(rooms) => self.has_rooms = !rooms.is_empty(),
            _ => {}
        }
    }

    /// The server cannot be reached, but the rooms are known from before.
    fn makes_do(&self) -> bool {
        let gone = matches!(self.sync, Some(SyncState::Offline | SyncState::Error(_)));
        self.is_signed_in() && gone && self.has_rooms
    }
}

pub struct Engine {
    pub owner: Arc<dyn Owner>,
    pub events: Arc<Events>,
    accounts: Mutex<HashMap<String, watch::Sender<AccountState>>>,
    /// The sessions whose messages are followed.
    followed: Mutex<HashSet<(String, String)>>,
    /// The rooms each account is invited to, to tell of new ones.
    invited: Mutex<HashMap<String, HashSet<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Engine {
    pub fn new(owner: Arc<dyn Owner>) -> Arc<Self> {
        let name = format!("{:08x}", rand::random::<u32>());
        Arc::new(Self {
            owner,
            events: Arc::new(Events::new(name)),
            accounts: Mutex::default(),
            followed: Mutex::default(),
            invited: Mutex::default(),
        })
    }

    pub fn hello(&self) -> Hello {
        Hello {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            desktop: self.owner.is_desktop(),
        }
    }

    /// Everything that comes out of an account has to pass here.
    pub fn observe(&self, core: &Core, event: &CoreEvent) {
        let id = core.account_id();
        lock(&self.accounts)
            .entry(id.clone())
            .or_default()
            .send_modify(|state| state.observe(event));
        match event {
            CoreEvent::IncomingCall(call) => {
                let mut told = self.event(&id, EventKind::Call, Some(&call.room_id), core);
                told.for_me = true;
                told.data = json!({
                    "sender_id": call.caller_id,
                    "sender_name": call.caller_name,
                    "video": call.video,
                });
                self.events.push(told);
            }
            CoreEvent::IncomingCallEnded { room_id } => {
                self.events
                    .push(self.event(&id, EventKind::CallEnded, Some(room_id), core));
            }
            CoreEvent::SessionExpired => {
                self.events
                    .push(self.event(&id, EventKind::SignedOut, None, core));
            }
            CoreEvent::Invites(invites) => {
                let now = invites
                    .iter()
                    .map(|invite| invite.room_id.clone())
                    .collect();
                let before = lock(&self.invited).insert(id.clone(), now);
                // The first list has those from before.
                let Some(before) = before else { return };
                for invite in invites.iter().filter(|i| !before.contains(&i.room_id)) {
                    let mut told = self.event(&id, EventKind::Invite, Some(&invite.room_id), core);
                    told.for_me = true;
                    told.room_name = Some(invite.name.clone());
                    told.data = json!({
                        "sender_id": invite.inviter_id,
                        "sender_name": invite.inviter_name,
                    });
                    self.events.push(told);
                }
            }
            _ => {}
        }
    }

    fn event(&self, account_id: &str, kind: EventKind, room: Option<&str>, core: &Core) -> Event {
        Event {
            cursor: String::new(),
            kind,
            account: self.user_id(account_id).unwrap_or_default(),
            room_id: room.map(str::to_owned),
            room_name: room.and_then(|id| {
                let rooms = core.rooms();
                Some(rooms.iter().find(|room| room.id == id)?.title().to_owned())
            }),
            for_me: false,
            own: false,
            data: Value::Null,
            gap: false,
        }
    }

    pub fn state(&self, account_id: &str) -> AccountState {
        lock(&self.accounts)
            .get(account_id)
            .map(|state| state.borrow().clone())
            .unwrap_or_default()
    }

    pub fn user_id(&self, account_id: &str) -> Option<String> {
        match self.state(account_id).session? {
            SessionState::LoggedIn { user_id, .. } => Some(user_id),
            _ => None,
        }
    }

    /// The account to work with: `wanted` by its Matrix ID or its ID in Diddy, else the default
    /// one. It is signed in, and its rooms are there as far as they can be.
    pub async fn core(self: &Arc<Self>, wanted: Option<&str>) -> Outcome<Core> {
        let core = self.any_core(wanted).await?;
        let id = core.account_id();
        let mut state = lock(&self.accounts).entry(id).or_default().subscribe();
        let decided = tokio::time::timeout(
            READY_TIMEOUT,
            state.wait_for(|state| {
                state.is_signed_in() || state.session == Some(SessionState::LoggedOut)
            }),
        );
        let signed_in = match decided.await {
            Ok(Ok(state)) => state.is_signed_in(),
            _ => return Err(Failure::new(Code::Timeout, "Signing in takes too long.")),
        };
        if !signed_in {
            return Err(Failure::not_signed_in());
        }
        // Later than that it works with what is there; the server says if that is not enough.
        let _ = tokio::time::timeout(SYNC_TIMEOUT, async {
            tokio::select! {
                _ = core.synced() => {}
                _ = state.wait_for(AccountState::makes_do) => {}
            }
        })
        .await;
        self.follow(&core);
        Ok(core)
    }

    /// The account to work with, signed in or not.
    pub async fn any_core(&self, wanted: Option<&str>) -> Outcome<Core> {
        let cores = self.owner.cores().await;
        let default = cores
            .first()
            .ok_or_else(|| Failure::new(Code::Failed, "Diddy has no account open."))?;
        let Some(wanted) = wanted else {
            return Ok(default.clone());
        };
        let profiles = default.connection_profiles().await?;
        let found = profiles
            .iter()
            .find(|profile| profile.id == wanted || profile.user_id.as_deref() == Some(wanted))
            .ok_or_else(|| {
                let known: Vec<_> = profiles
                    .iter()
                    .filter_map(|profile| profile.user_id.as_deref())
                    .collect();
                Failure::new(
                    Code::NotFound,
                    format!("No account {wanted}. There are: {}", known.join(", ")),
                )
            })?;
        if let Some(core) = cores.iter().find(|core| core.account_id() == found.id) {
            return Ok(core.clone());
        }
        self.owner.open(found.id.clone()).await
    }

    /// From now on the messages of the account are events. Asking again changes nothing.
    pub fn follow(self: &Arc<Self>, core: &Core) {
        let id = core.account_id();
        let Some(user_id) = self.user_id(&id) else {
            return;
        };
        let session = (id, user_id);
        if !lock(&self.followed).insert(session.clone()) {
            return;
        }
        let posts = core.watch_posts();
        let engine = self.clone();
        // Only to look up rooms. The session ends when its owner says so, and that ends `posts`.
        let core = core.clone();
        tokio::spawn(async move {
            while let Ok(new) = posts.recv().await {
                engine.tell(&session, &core, new);
            }
            lock(&engine.followed).remove(&session);
        });
    }

    fn tell(&self, (account_id, user_id): &(String, String), core: &Core, new: NewPost) {
        let kind = match new.post.kind {
            PostKind::Reaction => EventKind::Reaction,
            PostKind::Edit => EventKind::Edit,
            PostKind::Deletion => EventKind::Deletion,
            PostKind::Deleted => return,
            _ => EventKind::Message,
        };
        let mut event = self.event(account_id, kind, Some(&new.post.room_id), core);
        event.account.clone_from(user_id);
        event.own = new.post.own;
        event.gap = new.missed;
        let direct = core
            .rooms()
            .iter()
            .any(|room| room.id == new.post.room_id && room.is_direct);
        event.for_me = !new.post.own && (new.post.mentions_me || direct);
        event.data = serde_json::to_value(&new.post).unwrap_or_default();
        self.events.push(event);
    }

    /// Runs one command.
    pub async fn run(
        self: &Arc<Self>,
        name: &str,
        account: Option<String>,
        input: Value,
    ) -> Outcome {
        let command = command::find(name)
            .ok_or_else(|| Failure::invalid(format!("There is no command {name}.")))?;
        let context = Context {
            engine: self.clone(),
            account,
        };
        (command.run)(context, input).await
    }

    /// `filter` with the ID of its room.
    pub async fn with_room_id(
        self: &Arc<Self>,
        mut filter: Filter,
        account: Option<&str>,
    ) -> Outcome<Filter> {
        // Also has the account followed.
        let core = self.core(account).await?;
        if let Some(room) = &filter.room {
            filter.room = Some(command::room_id(&core, room)?);
        }
        Ok(filter)
    }

    /// Talks with one front end until it hangs up.
    pub async fn serve(self: Arc<Self>, stream: tokio::net::TcpStream, gate: Arc<dyn Gate>) {
        let (reading, mut writing) = stream.into_split();
        let (replies, mut outgoing) = tokio::sync::mpsc::channel::<Line>(64);
        let hello = serde_json::to_string(&self.hello()).unwrap_or_default();
        let hello = Line {
            text: hello,
            owed: None,
        };
        let _ = replies.send(hello).await;
        let writer = tokio::spawn(async move {
            while let Some(Line { mut text, owed }) = outgoing.recv().await {
                text.push('\n');
                if writing.write_all(text.as_bytes()).await.is_err() {
                    // Takes along what is queued: nobody is there to read it.
                    return;
                }
                drop(owed);
            }
        });
        let mut lines = Lines::new(reading);
        let mut watching = tokio::task::JoinSet::new();
        while let Ok(Some(line)) = lines.next().await {
            let Request { id, ask } = match serde_json::from_str(&line) {
                Ok(request) => request,
                Err(err) => {
                    tracing::warn!("a request makes no sense: {err}");
                    break;
                }
            };
            let engine = self.clone();
            let replies = replies.clone();
            match ask {
                Ask::Run {
                    command,
                    account,
                    input,
                } => {
                    let waits = command::find(&command).is_some_and(|command| command.waits);
                    let owed = if waits {
                        None
                    } else {
                        let begins = gate.begin();
                        let owed = Some(Owed(gate.clone()));
                        if !begins {
                            reply(&replies, id, Say::Leaving, owed).await;
                            continue;
                        }
                        owed
                    };
                    // Goes on if the client hangs up: a message is sent or not, never half.
                    tokio::spawn(async move {
                        let outcome = engine.run(&command, account, input).await;
                        reply(&replies, id, outcome.into(), owed).await;
                    });
                }
                Ask::Watch {
                    account,
                    filter,
                    after,
                } => {
                    watching.spawn(async move {
                        let filter = match engine.with_room_id(filter, account.as_deref()).await {
                            Ok(filter) => filter,
                            Err(failure) => {
                                reply(&replies, id, Say::Error(failure), None).await;
                                return;
                            }
                        };
                        let mut follower = engine.events.follow(filter, after.as_deref());
                        if after.is_none() {
                            let start = Value::String(follower.cursor());
                            reply(&replies, id, Say::Result(start), None).await;
                        }
                        loop {
                            for event in follower.take(100) {
                                if !reply(&replies, id, Say::Event(Box::new(event)), None).await {
                                    return;
                                }
                            }
                            follower.more().await;
                        }
                    });
                }
                Ask::Stop => {
                    // First of all: once it leaves, it waits only for what it owes by then.
                    gate.begin();
                    let owed = Owed(gate.clone());
                    let stops = engine.owner.stop();
                    let said = Say::Result(json!({ "stopping": stops }));
                    reply(&replies, id, said, Some(owed)).await;
                }
            }
        }
        watching.shutdown().await;
        drop(replies);
        // The answers of commands still running.
        let _ = writer.await;
    }
}

async fn reply(
    replies: &tokio::sync::mpsc::Sender<Line>,
    id: u64,
    say: Say,
    owed: Option<Owed>,
) -> bool {
    let text = serde_json::to_string(&Reply { id, say }).unwrap_or_default();
    replies.send(Line { text, owed }).await.is_ok()
}

/// Counts the requests without an answer, for a process that may have to end.
pub trait Gate: Send + Sync + 'static {
    /// `false`: a command must not begin any more. [`Self::finish`] is due all the same.
    fn begin(&self) -> bool;
    fn finish(&self);
}

/// A request that [`Gate::begin`] counted. Dropped when its answer is written, not when it is only
/// queued: a process that ends takes the queue with it. Also dropped when nobody can read it.
struct Owed(Arc<dyn Gate>);

impl Drop for Owed {
    fn drop(&mut self) {
        self.0.finish();
    }
}

/// On its way to a front end.
struct Line {
    text: String,
    owed: Option<Owed>,
}

/// Lines of bounded length.
pub struct Lines<R> {
    reader: BufReader<R>,
}

impl<R: tokio::io::AsyncRead + Unpin> Lines<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader: BufReader::with_capacity(16 * 1024, reader),
        }
    }

    pub async fn next(&mut self) -> std::io::Result<Option<String>> {
        let mut line = Vec::new();
        loop {
            let read = self.reader.fill_buf().await?;
            if read.is_empty() {
                // A line that was cut off is no line.
                return Ok(None);
            }
            let end = read.iter().position(|byte| *byte == b'\n');
            line.extend_from_slice(&read[..end.unwrap_or(read.len())]);
            let used = end.map_or(read.len(), |end| end + 1);
            self.reader.consume(used);
            if line.len() > MAX_LINE {
                return Err(std::io::Error::other("the line is too long"));
            }
            if end.is_some() {
                return String::from_utf8(line)
                    .map(Some)
                    .map_err(std::io::Error::other);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use diddy_core::RoomSummary;

    use super::life::Life;
    use super::*;

    /// A process without a window with one client. Once it may end, it looks what the client has
    /// got: nothing is written any more after that.
    struct Ending {
        life: Mutex<Life>,
        client: Mutex<Option<std::io::BufReader<std::net::TcpStream>>>,
        /// The client is gone as soon as it has asked for the stop.
        hangs_up: bool,
        got: Mutex<Vec<String>>,
        over: tokio::sync::Notify,
    }

    impl Ending {
        fn change<T>(&self, change: impl FnOnce(&mut Life) -> T) -> T {
            let mut life = lock(&self.life);
            let was_over = life.is_over();
            let changed = change(&mut life);
            if life.is_over() && !was_over {
                if let Some(client) = lock(&self.client).as_mut() {
                    // The greeting and two answers. This thread also runs the writer, so what is
                    // not written yet does not come, and the read times out.
                    let lines = std::io::BufRead::lines(client).take(3);
                    *lock(&self.got) = lines.map_while(Result::ok).collect();
                }
                self.over.notify_one();
            }
            changed
        }
    }

    impl Gate for Ending {
        fn begin(&self) -> bool {
            self.change(Life::begin)
        }

        fn finish(&self) {
            self.change(Life::finish);
        }
    }

    impl Owner for Ending {
        fn is_desktop(&self) -> bool {
            false
        }

        fn cores(&self) -> BoxFuture<'_, Vec<Core>> {
            Box::pin(async { Vec::new() })
        }

        fn open(&self, _: String) -> BoxFuture<'_, Outcome<Core>> {
            Box::pin(async { Err(Failure::not_signed_in()) })
        }

        fn on_desktop(&self, _: &'static str, _: Value) -> BoxFuture<'_, Outcome> {
            Box::pin(async { Err(Failure::not_signed_in()) })
        }

        fn stop(&self) -> bool {
            if self.hangs_up {
                *lock(&self.client) = None;
            }
            self.change(Life::leave);
            true
        }
    }

    /// What a client that sends a command and a stop has got when the process may end.
    async fn got_by_the_end(hangs_up: bool) -> Vec<String> {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let command = Ask::Run {
            command: "no.such".into(),
            account: None,
            input: Value::Null,
        };
        for (id, ask) in [(1, command), (2, Ask::Stop)] {
            let line = serde_json::to_string(&Request { id, ask }).unwrap();
            writeln!(client, "{line}").unwrap();
        }
        let process = Arc::new(Ending {
            life: Mutex::default(),
            client: Mutex::new(Some(std::io::BufReader::new(client))),
            hangs_up,
            got: Mutex::default(),
            over: tokio::sync::Notify::new(),
        });
        let engine = Engine::new(process.clone());
        tokio::spawn(engine.serve(stream, process.clone()));
        tokio::time::timeout(Duration::from_secs(30), process.over.notified())
            .await
            .expect("it ends");
        lock(&process.got).clone()
    }

    #[tokio::test]
    async fn it_ends_only_once_its_answers_are_written() {
        let got = got_by_the_end(false).await;
        let mut answered: Vec<_> = got
            .iter()
            .skip(1)
            .map(|line| serde_json::from_str::<Reply>(line).unwrap().id)
            .collect();
        answered.sort_unstable();
        assert_eq!(answered, [1, 2], "{got:?}");
    }

    #[tokio::test]
    async fn it_ends_although_who_asked_for_it_is_gone() {
        got_by_the_end(true).await;
    }

    fn signed_in() -> CoreEvent {
        CoreEvent::Session(SessionState::LoggedIn {
            user_id: "@me:x".into(),
            device_id: "D".into(),
        })
    }

    fn after(events: &[CoreEvent]) -> AccountState {
        let mut state = AccountState::default();
        for event in events {
            state.observe(event);
        }
        state
    }

    #[test]
    fn without_a_connection_the_rooms_from_before_have_to_do() {
        let rooms = CoreEvent::Rooms(vec![RoomSummary::default()]);
        let offline = CoreEvent::Sync(SyncState::Offline);
        assert!(!after(&[signed_in(), offline.clone()]).makes_do());
        assert!(!after(&[signed_in(), rooms.clone()]).makes_do());
        let running = CoreEvent::Sync(SyncState::Running);
        assert!(!after(&[signed_in(), rooms.clone(), running]).makes_do());
        assert!(after(&[signed_in(), rooms.clone(), offline.clone()]).makes_do());
        let signed_out = CoreEvent::Session(SessionState::LoggedOut);
        let gone = after(&[signed_in(), rooms, offline, signed_out]);
        assert!(!gone.makes_do() && !gone.is_signed_in());
    }

    #[tokio::test]
    async fn lines_end_where_they_end() {
        let mut lines = Lines::new(&b"one\n\ntwo\ncut"[..]);
        assert_eq!(lines.next().await.unwrap().as_deref(), Some("one"));
        assert_eq!(lines.next().await.unwrap().as_deref(), Some(""));
        assert_eq!(lines.next().await.unwrap().as_deref(), Some("two"));
        assert_eq!(lines.next().await.unwrap(), None);
    }
}
