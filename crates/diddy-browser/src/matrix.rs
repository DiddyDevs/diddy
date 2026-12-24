//! All use of the Matrix SDK. The page gets plain values ([`Update`]) through a
//! channel; dropping a [`Watch`] or an [`OpenRoom`] stops its work.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use async_channel::{Receiver, Sender};
use futures_util::future::RemoteHandle;
use futures_util::{FutureExt as _, StreamExt as _, pin_mut};
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::encryption::recovery::RecoveryError;
use matrix_sdk::encryption::secret_storage::SecretStorageError;
use matrix_sdk::encryption::{BackupDownloadStrategy, EncryptionSettings};
use matrix_sdk::latest_events::{LatestEventValue, LocalLatestEventValue};
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
use matrix_sdk::ruma::events::room::message::{MessageType, RoomMessageEventContent};
use matrix_sdk::ruma::events::{AnyMessageLikeEventContent, AnySyncTimelineEvent};
use matrix_sdk::ruma::{OwnedRoomId, RoomId, UserId};
use matrix_sdk::send_queue::RoomSendQueueUpdate;
use matrix_sdk::{Client, ClientBuilder, Room, SessionChange, SessionMeta, SessionTokens};
use matrix_sdk_ui::room_list_service::RoomListLoadingState;
use matrix_sdk_ui::room_list_service::filters::{
    new_filter_all, new_filter_deduplicate_versions, new_filter_joined, new_filter_not,
    new_filter_space,
};
use matrix_sdk_ui::sync_service::{State, SyncService};
use matrix_sdk_ui::timeline::{
    EncryptedMessage, EventSendState, EventTimelineItem, MsgLikeKind, RoomExt as _, Timeline,
    TimelineDetails, TimelineFocus, TimelineItem, TimelineItemContent, TimelineItemKind,
    VirtualTimelineItem, default_event_filter,
};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use wasm_bindgen_futures::spawn_local;

use crate::browser;
use crate::rules::rooms::{self, Preview};
use crate::rules::session::Saved;
use crate::rules::text::{self, one_line};
use crate::rules::timeline::{Body, Message, Sending, clamp_body};
use crate::rules::{recovery, retry};

/// How the new device shows up in the account's list of sessions.
const DEVICE_NAME: &str = "Diddy (Browser)";
/// Messages fetched at a time when scrolling up.
const PAGE: u16 = 30;
/// Most rooms listed.
const ROOMS: usize = 2000;

/// How the connection to the homeserver is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Connecting,
    Online,
    /// The network is gone.
    Offline,
    /// The server does not answer as it should.
    Failing,
}

/// What the session tells the page.
#[derive(Debug)]
pub enum Update {
    /// All joined rooms, sorted.
    Rooms(Vec<rooms::Room>),
    /// The server has told all rooms at least once.
    RoomsLoaded,
    Status(Status),
    NeedsRecovery(bool),
    SessionEnded,
    Messages {
        ticket: u64,
        messages: Vec<Message>,
        at_start: bool,
    },
    Paged {
        ticket: u64,
        reached_start: bool,
        failed: bool,
    },
    SendRejected {
        room: String,
        text: String,
    },
}

/// IndexedDB transactions can commit before the next timer fires. GPUI
/// schedules foreground work with setTimeout, so poll SDK futures in browser
/// microtasks instead. Dropping the handle cancels the work on room changes.
pub fn spawn<T: 'static>(work: impl Future<Output = T> + 'static) -> RemoteHandle<T> {
    let (task, handle) = work.remote_handle();
    spawn_local(task);
    handle
}

/// A signed-in client.
#[derive(Clone)]
pub struct Session {
    client: Client,
    sync: Rc<SyncService>,
}

/// The session's background work.
pub struct Watch {
    _tasks: Vec<RemoteHandle<()>>,
}

/// The work for the room on screen.
pub struct OpenRoom {
    commands: Sender<Command>,
    _task: RemoteHandle<()>,
}

pub enum Command {
    Paginate,
    MarkRead,
    /// Send a failed message again.
    Retry(String),
    /// Give a failed message up.
    Discard(String),
}

impl OpenRoom {
    pub fn tell(&self, command: Command) {
        // The channel has no bound, and is only closed with the task.
        let _ = self.commands.try_send(command);
    }
}

fn builder(builder: ClientBuilder, store: &str) -> ClientBuilder {
    // The access token lies in the same origin's storage, so a passphrase for
    // the database would be kept right next to it.
    builder
        .indexeddb_store(store, None)
        .with_encryption_settings(EncryptionSettings {
            auto_enable_cross_signing: true,
            auto_enable_backups: true,
            backup_download_strategy: BackupDownloadStrategy::OneShot,
        })
}

impl Session {
    /// Signs in and keeps the session's keys in the databases named `store`.
    pub async fn login(
        homeserver: &str,
        username: &str,
        password: &str,
        store: &str,
    ) -> Result<(Self, Saved), String> {
        let client = builder(
            Client::builder().server_name_or_homeserver_url(homeserver),
            store,
        )
        .build()
        .await
        .map_err(|err| err.to_string())?;
        client
            .matrix_auth()
            .login_username(username, password)
            .initial_device_display_name(DEVICE_NAME)
            .await
            .map_err(|err| err.to_string())?;
        let Some(session) = client.matrix_auth().session() else {
            return Err("the server gave no session".to_owned());
        };
        let saved = Saved::new(
            client.homeserver().to_string(),
            store.to_owned(),
            session.meta.user_id.to_string(),
            session.meta.device_id.to_string(),
            session.tokens.access_token,
        );
        Ok((Self::new(client).await?, saved))
    }

    pub async fn restore(saved: &Saved) -> Result<Self, String> {
        let client = builder(
            Client::builder().homeserver_url(&saved.homeserver),
            &saved.store,
        )
        .build()
        .await
        .map_err(|err| err.to_string())?;
        let session = MatrixSession {
            meta: SessionMeta {
                user_id: UserId::parse(&saved.user_id).map_err(|err| err.to_string())?,
                device_id: saved.device_id.as_str().into(),
            },
            tokens: SessionTokens {
                access_token: saved.access_token.clone(),
                refresh_token: None,
            },
        };
        client
            .restore_session(session)
            .await
            .map_err(|err| err.to_string())?;
        Self::new(client).await
    }

    async fn new(client: Client) -> Result<Self, String> {
        let sync = SyncService::builder(client.clone())
            .with_offline_mode()
            .build()
            .await
            .map_err(|err| err.to_string())?;
        Ok(Self {
            client,
            sync: Rc::new(sync),
        })
    }

    pub fn user_id(&self) -> String {
        self.client
            .user_id()
            .map(ToString::to_string)
            .unwrap_or_default()
    }

    /// Starts syncing and reports all that happens on `updates`.
    pub fn watch(&self, updates: &Sender<Update>) -> Watch {
        let tasks = vec![
            spawn(watch_session(self.client.clone(), updates.clone())),
            spawn(watch_sync(self.sync.clone(), updates.clone())),
            spawn(watch_rooms(self.sync.clone(), updates.clone())),
            spawn(watch_encryption(self.client.clone(), updates.clone())),
            spawn(watch_send_queue(self.client.clone())),
        ];
        Watch { _tasks: tasks }
    }

    pub fn open(&self, room_id: &str, ticket: u64, updates: &Sender<Update>) -> OpenRoom {
        let (commands, receiver) = async_channel::unbounded();
        let room = run_room(
            self.clone(),
            room_id.to_owned(),
            ticket,
            receiver,
            updates.clone(),
        );
        OpenRoom {
            commands,
            _task: spawn(room),
        }
    }

    /// Queues a message; the timeline shows it at once. Does not depend on the
    /// room staying open.
    pub async fn send(&self, room_id: &str, text: &str) -> Result<(), String> {
        let room = self.room(room_id).ok_or("unknown room")?;
        let content = RoomMessageEventContent::text_markdown(text);
        room.send_queue()
            .send(AnyMessageLikeEventContent::RoomMessage(content))
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    fn room(&self, room_id: &str) -> Option<Room> {
        self.client.get_room(&RoomId::parse(room_id).ok()?)
    }

    pub async fn recover(&self, key: &str) -> Result<(), String> {
        self.client
            .encryption()
            .recovery()
            .recover(key)
            .await
            .map_err(|err| {
                let wrong = matches!(
                    err,
                    RecoveryError::SecretStorage(SecretStorageError::SecretStorageKey(_))
                );
                recovery::failure(wrong).to_owned()
            })
    }

    /// Tells the server to forget the session. Gives up after a while: signing
    /// out must work without a server too.
    pub async fn logout(&self) {
        self.sync.stop().await;
        let logout = self.client.logout().fuse();
        let timeout = browser::sleep(std::time::Duration::from_secs(10)).fuse();
        pin_mut!(logout, timeout);
        futures_util::future::select(logout, timeout).await;
    }
}

async fn watch_session(client: Client, updates: Sender<Update>) {
    let mut changes = client.subscribe_to_session_changes();
    loop {
        match changes.recv().await {
            Ok(SessionChange::UnknownToken(_)) => {
                let _ = updates.send(Update::SessionEnded).await;
            }
            Ok(SessionChange::TokensRefreshed) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }
    }
}

async fn watch_sync(sync: Rc<SyncService>, updates: Sender<Update>) {
    let mut states = sync.state();
    let mut failures = 0_u32;
    sync.start().await;
    let mut state = states.get();
    loop {
        let status = match state {
            State::Idle => Status::Connecting,
            State::Running => {
                failures = 0;
                Status::Online
            }
            State::Offline => Status::Offline,
            State::Terminated | State::Error(_) => Status::Failing,
        };
        let _ = updates.send(Update::Status(status)).await;
        if status == Status::Failing {
            failures = failures.saturating_add(1);
            browser::sleep(retry::sync(failures)).await;
            sync.start().await;
        }
        let Some(next) = states.next().await else {
            break;
        };
        state = next;
    }
}

async fn watch_rooms(sync: Rc<SyncService>, updates: Sender<Update>) {
    let list = match sync.room_list_service().all_rooms().await {
        Ok(list) => list,
        Err(err) => {
            tracing::error!("cannot list the rooms: {err}");
            return;
        }
    };
    let (entries, controller) = list.entries_with_dynamic_adapters(ROOMS);
    controller.set_filter(Box::new(new_filter_all(vec![
        Box::new(new_filter_joined()),
        Box::new(new_filter_not(Box::new(new_filter_space()))),
        Box::new(new_filter_deduplicate_versions()),
    ])));
    let loading = list.loading_state();
    let loaded = {
        let updates = updates.clone();
        let mut loading = loading.clone();
        async move {
            let mut state = loading.get();
            while matches!(state, RoomListLoadingState::NotLoaded) {
                let Some(next) = loading.next().await else {
                    return;
                };
                state = next;
            }
            let _ = updates.send(Update::RoomsLoaded).await;
        }
    };
    let rooms = async move {
        pin_mut!(entries);
        let mut items = Default::default();
        let mut shown = None;
        while let Some(diffs) = entries.next().await {
            for diff in diffs {
                diff.apply(&mut items);
            }
            // What is there already is described in one go.
            while let Some(Some(diffs)) = entries.next().now_or_never() {
                for diff in diffs {
                    diff.apply(&mut items);
                }
            }
            let mut described = Vec::with_capacity(items.len());
            for item in &items {
                described.push(describe(item).await);
            }
            rooms::sort(&mut described);
            if shown.as_ref() != Some(&described) {
                shown = Some(described.clone());
                let _ = updates.send(Update::Rooms(described)).await;
            }
            // Receipts and typing come in bursts.
            browser::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    futures_util::future::join(loaded, rooms).await;
}

async fn describe(room: &Room) -> rooms::Room {
    let name = match room.cached_display_name() {
        Some(name) => name.to_string(),
        None => room
            .display_name()
            .await
            .map(|name| name.to_string())
            .unwrap_or_default(),
    };
    let name = text::user_name(Some(&name), room.room_id().as_str());
    let members = room.joined_members_count();
    // A group room left in `m.direct` keeps its own look.
    let direct = room.is_direct().await.unwrap_or(false) && room.active_members_count() <= 2;
    let server = room.unread_notification_counts();
    let unread = rooms::unread(
        room.encryption_state().is_encrypted(),
        (server.notification_count, server.highlight_count),
        (room.num_unread_notifications(), room.num_unread_mentions()),
        room.is_marked_unread(),
    );
    rooms::Room {
        id: room.room_id().to_string(),
        name,
        topic: room
            .topic()
            .map(|topic| one_line(&topic))
            .filter(|topic| !topic.is_empty()),
        members,
        direct,
        public: room.is_public().unwrap_or(false),
        recency: room.recency_stamp().map(u64::from),
        unread,
        preview: preview(room, direct).await,
    }
}

fn local_event(value: &LocalLatestEventValue, own: &str) -> Value {
    let (content, kind) = value.content.raw();
    json!({
        "type": kind,
        "sender": own,
        "origin_server_ts": u64::from(value.timestamp.0),
        "content": content.deserialize_as_unchecked::<Value>().unwrap_or(Value::Null),
    })
}

async fn preview(room: &Room, direct: bool) -> Option<Preview> {
    let own = room.own_user_id().as_str();
    // Not the timeline's method of the same name.
    let base: &matrix_sdk_base::Room = room;
    let (event, failed) = match base.latest_event() {
        LatestEventValue::Remote(event) => {
            (event.raw().deserialize_as_unchecked::<Value>().ok()?, false)
        }
        LatestEventValue::LocalIsSending(value)
        | LatestEventValue::LocalHasBeenSent { value, .. } => (local_event(&value, own), false),
        LatestEventValue::LocalCannotBeSent(value) => (local_event(&value, own), true),
        LatestEventValue::None | LatestEventValue::RemoteInvite { .. } => return None,
    };
    let text = rooms::preview_text(&event)?;
    let sender = event["sender"].as_str()?;
    let mine = sender == own;
    let name = if mine || direct {
        None
    } else {
        let id = UserId::parse(sender).ok()?;
        let member = room.get_member_no_sync(&id).await.ok().flatten();
        Some(text::user_name(
            member.as_ref().and_then(|member| member.display_name()),
            sender,
        ))
    };
    Some(Preview {
        text,
        at_ms: event["origin_server_ts"].as_u64().unwrap_or_default(),
        own: mine,
        sender: name,
        failed,
    })
}

async fn watch_encryption(client: Client, updates: Sender<Update>) {
    let encryption = client.encryption();
    let verification = encryption.verification_state();
    let store = encryption.recovery();
    let current = {
        let verification = verification.clone();
        let client = client.clone();
        move || {
            use matrix_sdk::encryption::VerificationState;
            use matrix_sdk::encryption::recovery::RecoveryState;
            let verification = match verification.get() {
                VerificationState::Unknown => recovery::Verification::Unknown,
                VerificationState::Verified => recovery::Verification::Verified,
                VerificationState::Unverified => recovery::Verification::Unverified,
            };
            let state = match client.encryption().recovery().state() {
                RecoveryState::Unknown => recovery::Recovery::Unknown,
                RecoveryState::Disabled => recovery::Recovery::Disabled,
                RecoveryState::Enabled => recovery::Recovery::Enabled,
                RecoveryState::Incomplete => recovery::Recovery::Incomplete,
            };
            recovery::needed(verification, state)
        }
    };
    let changes =
        futures_util::stream::select(verification.map(|_| ()), store.state_stream().map(|_| ()));
    pin_mut!(changes);
    while changes.next().await.is_some() {
        let _ = updates.send(Update::NeedsRecovery(current())).await;
    }
}

/// Sends what is left from before, and switches a room's queue on again after
/// an error that may pass.
async fn watch_send_queue(client: Client) {
    let queue = client.send_queue();
    let mut errors = queue.subscribe_errors();
    let mut sent = queue.subscribe();
    queue.set_enabled(true).await;
    let mut failures: HashMap<OwnedRoomId, u32> = HashMap::new();
    loop {
        let error = errors.recv().fuse();
        let update = sent.recv().fuse();
        pin_mut!(error, update);
        match futures_util::future::select(error, update).await {
            futures_util::future::Either::Left((Ok(error), _)) if error.is_recoverable => {
                let count = failures.entry(error.room_id.clone()).or_default();
                *count = count.saturating_add(1);
                let delay = retry::send(*count);
                let client = client.clone();
                spawn_local(async move {
                    browser::sleep(delay).await;
                    if let Some(room) = client.get_room(&error.room_id) {
                        room.send_queue().set_enabled(true);
                    }
                });
            }
            futures_util::future::Either::Right((Ok(update), _)) => {
                if matches!(update.update, RoomSendQueueUpdate::SentEvent { .. }) {
                    failures.remove(&update.room_id);
                }
            }
            futures_util::future::Either::Left((Err(RecvError::Closed), _))
            | futures_util::future::Either::Right((Err(RecvError::Closed), _)) => break,
            _ => {}
        }
    }
}

enum RoomEvent<D> {
    Changes(D),
    Command(Command),
}

async fn run_room(
    session: Session,

    room_id: String,
    ticket: u64,
    commands: Receiver<Command>,
    updates: Sender<Update>,
) {
    let failed = Update::Paged {
        ticket,
        reached_start: false,
        failed: true,
    };
    let Some(room) = session.room(&room_id) else {
        let _ = updates.send(failed).await;
        return;
    };
    session
        .sync
        .room_list_service()
        .set_room_subscriptions(&[room.room_id()])
        .await;
    let timeline = room
        .timeline_builder()
        .with_focus(TimelineFocus::Live {
            hide_threaded_events: false,
        })
        // Joins, renames and the like are left out.
        .event_filter(|event, rules| {
            matches!(event, AnySyncTimelineEvent::MessageLike(_))
                && default_event_filter(event, rules)
        })
        .build()
        .await;
    let timeline = match timeline {
        Ok(timeline) => Rc::new(timeline),
        Err(err) => {
            tracing::error!("cannot open the room's timeline: {err}");
            let _ = updates.send(failed).await;
            return;
        }
    };
    let (mut items, changes) = timeline.subscribe().await;
    let _ = updates.send(snapshot(ticket, items.iter())).await;
    // Senders' names come with the member list.
    let _members = spawn({
        let timeline = timeline.clone();
        async move { timeline.fetch_members().await }
    });
    let events = futures_util::stream::select(
        changes.map(RoomEvent::Changes),
        commands.map(RoomEvent::Command),
    );
    pin_mut!(events);
    let mut paging = None;
    let mut marking = None;
    while let Some(event) = events.next().await {
        match event {
            RoomEvent::Changes(diffs) => {
                for diff in diffs {
                    diff.apply(&mut items);
                }
                let _ = updates.send(snapshot(ticket, items.iter())).await;
            }
            RoomEvent::Command(Command::Paginate) => {
                paging = Some(spawn(paginate(timeline.clone(), ticket, updates.clone())));
            }
            RoomEvent::Command(Command::MarkRead) => {
                let timeline = timeline.clone();
                marking = Some(spawn(async move {
                    for kind in [ReceiptType::Read, ReceiptType::FullyRead] {
                        if let Err(err) = timeline.mark_as_read(kind).await {
                            tracing::warn!("cannot mark as read: {err}");
                        }
                    }
                }));
            }
            RoomEvent::Command(command @ (Command::Retry(_) | Command::Discard(_))) => {
                let (Command::Retry(key) | Command::Discard(key)) = &command else {
                    continue;
                };
                let handle = items
                    .iter()
                    .find(|item| item.unique_id().0 == *key)
                    .and_then(|item| item.as_event()?.local_echo_send_handle());
                if let Some(handle) = handle {
                    let outcome = if matches!(command, Command::Retry(_)) {
                        room.send_queue().set_enabled(true);
                        handle.unwedge().await.map_err(|err| err.to_string())
                    } else {
                        handle
                            .abort()
                            .await
                            .map(|_| ())
                            .map_err(|err| err.to_string())
                    };
                    if let Err(err) = outcome {
                        tracing::warn!("cannot act on the unsent message: {err}");
                    }
                }
            }
        }
    }
    drop((paging, marking));
}

async fn paginate(timeline: Rc<Timeline>, ticket: u64, updates: Sender<Update>) {
    let result = timeline.paginate_backwards(PAGE).await;
    if let Err(err) = &result {
        tracing::warn!("cannot load older messages: {err}");
    }
    let _ = updates
        .send(Update::Paged {
            ticket,
            reached_start: matches!(result, Ok(true)),
            failed: result.is_err(),
        })
        .await;
}

fn snapshot<'a>(ticket: u64, items: impl Iterator<Item = &'a Arc<TimelineItem>>) -> Update {
    let mut messages = Vec::new();
    let mut at_start = false;
    for item in items {
        match item.kind() {
            TimelineItemKind::Event(event) => {
                messages.extend(message(item.unique_id().0.clone(), event));
            }
            TimelineItemKind::Virtual(virtual_item) => {
                at_start |= matches!(virtual_item, VirtualTimelineItem::TimelineStart);
            }
        }
    }
    Update::Messages {
        ticket,
        messages,
        at_start,
    }
}

fn message(key: String, event: &EventTimelineItem) -> Option<Message> {
    let (body, edited) = body(event.content())?;
    let sender_id = event.sender().to_string();
    let sender_name = match event.sender_profile() {
        TimelineDetails::Ready(profile) => {
            let name = text::user_name(profile.display_name.as_deref(), &sender_id);
            if profile.display_name_ambiguous {
                format!("{name} ({sender_id})")
            } else {
                name
            }
        }
        _ => text::user_name(None, &sender_id),
    };
    let sending = match event.send_state() {
        None | Some(EventSendState::Sent { .. }) => Sending::Sent,
        Some(EventSendState::NotSentYet { .. }) => Sending::Sending,
        Some(EventSendState::SendingFailed { .. }) => Sending::Failed,
    };
    Some(Message {
        key,
        sender_id,
        sender_name,
        at_ms: u64::from(event.timestamp().0),
        body,
        edited,
        sending,
    })
}

/// What the message says and whether it was edited. `None` for what is not a
/// message.
fn body(content: &TimelineItemContent) -> Option<(Body, bool)> {
    let unsupported = |kind: &str| Body::Unsupported(kind.to_owned());
    let TimelineItemContent::MsgLike(like) = content else {
        return match content {
            TimelineItemContent::CallInvite | TimelineItemContent::RtcNotification { .. } => {
                Some((unsupported(diddy_i18n::t!("Call")), false))
            }
            TimelineItemContent::FailedToParseMessageLike { .. } => {
                Some((unsupported(diddy_i18n::t!("Message")), false))
            }
            _ => None,
        };
    };
    let words = |text: &str| clamp_body(&text::clean(text));
    Some(match &like.kind {
        MsgLikeKind::Message(message) => {
            let body = match message.msgtype() {
                MessageType::Text(text) => Body::Text(words(&text.body)),
                MessageType::Notice(notice) => Body::Notice(words(&notice.body)),
                MessageType::ServerNotice(notice) => Body::Notice(words(&notice.body)),
                MessageType::Emote(emote) => Body::Emote(words(&emote.body)),
                MessageType::Image(_) => unsupported(diddy_i18n::t!("Photo")),
                MessageType::Video(_) => unsupported(diddy_i18n::t!("Video")),
                MessageType::Audio(_) => unsupported(diddy_i18n::t!("Audio")),
                MessageType::File(file) => unsupported(&format!("📎 {}", one_line(&file.body))),
                MessageType::Location(_) => unsupported(diddy_i18n::t!("Location")),
                MessageType::VerificationRequest(_) => {
                    unsupported(diddy_i18n::t!("Verification request"))
                }
                other => Body::Text(words(other.body())),
            };
            (body, message.is_edited())
        }
        MsgLikeKind::Sticker(_) => (unsupported(diddy_i18n::t!("Sticker")), false),
        MsgLikeKind::Poll(_) => (unsupported(diddy_i18n::t!("Poll")), false),
        MsgLikeKind::LiveLocation(_) => (unsupported(diddy_i18n::t!("Location")), false),
        MsgLikeKind::Redacted => (Body::Deleted, false),
        MsgLikeKind::UnableToDecrypt(encrypted) => (
            Body::Undecryptable {
                waiting: may_still_arrive(encrypted),
            },
            false,
        ),
        MsgLikeKind::Other(_) => (unsupported(diddy_i18n::t!("Message")), false),
    })
}

fn may_still_arrive(encrypted: &EncryptedMessage) -> bool {
    use matrix_sdk_base::crypto::types::events::UtdCause;
    matches!(
        encrypted,
        EncryptedMessage::MegolmV1AesSha2 {
            cause: UtdCause::Unknown | UtdCause::UnknownDevice | UtdCause::SentBeforeWeJoined,
            ..
        }
    )
}
