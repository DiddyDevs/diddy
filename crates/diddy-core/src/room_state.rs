//! Reads rooms and spaces from the local store into plain data.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use futures_util::stream::{self, StreamExt as _};
use matrix_sdk::deserialized_responses::{RawSyncOrStrippedState, SyncOrStrippedState};
use matrix_sdk::latest_events::LatestEventValue;
use matrix_sdk::ruma::events::{SyncStateEvent, space::child::SpaceChildEventContent};
use matrix_sdk::ruma::{OwnedRoomId, OwnedUserId, RoomId, UserId};
use matrix_sdk::store::StateStoreExt as _;
use matrix_sdk::sync::{JoinedRoomUpdate, State};
use matrix_sdk::{Client, Room, RoomState as Membership};
use matrix_sdk_base::RoomInfoNotableUpdateReasons;

use crate::child_order::ChildOrder;
use crate::direct;
use crate::events::{CoreEvent, RoomSummary, SpaceSummary};
use crate::inbox::PreviewText;
use crate::latest_message::{self, LatestMessage};
use crate::membership::{InviteKind, InviteSummary, LeftRoomSummary};
use crate::retention;
use crate::spaces::{self, RawSpace};
use crate::trust;
use crate::trust::refresh::{Changed, Key};

mod local_reads;
pub(crate) use local_reads::{LocalReads, RoomCounts, counts_at, newest_event};

/// Everything the sidebar needs, computed from one pass over the known rooms.
pub(crate) struct RoomState {
    pub spaces: Vec<SpaceSummary>,
    pub rooms: Vec<RoomSummary>,
    pub invites: Vec<InviteSummary>,
    pub left_rooms: Vec<LeftRoomSummary>,
}

/// What the UI was last sent of the room state. Nearly every sync response
/// (a typing notice, a read receipt, a message in an open room) rebuilds the
/// room state without changing it; resending it would redraw every view that
/// reads the room list, so only the lists that changed go out.
#[derive(Default)]
pub(crate) struct RoomStateEcho {
    invites: Option<Vec<InviteSummary>>,
    left_rooms: Option<Vec<LeftRoomSummary>>,
    spaces: Option<Vec<SpaceSummary>>,
    rooms: Option<Vec<RoomSummary>>,
}

impl RoomStateEcho {
    /// The events for the parts of `state` that differ from what was sent
    /// last, in the order the UI needs them (spaces before rooms, so no room
    /// points to an unknown space); they count as sent from now on.
    pub(crate) fn changes(&mut self, state: RoomState) -> Vec<CoreEvent> {
        let mut events = Vec::new();
        if let Some(invites) = changed(&mut self.invites, state.invites) {
            events.push(CoreEvent::Invites(invites));
        }
        if let Some(left_rooms) = changed(&mut self.left_rooms, state.left_rooms) {
            events.push(CoreEvent::LeftRooms(left_rooms));
        }
        if let Some(spaces) = changed(&mut self.spaces, state.spaces) {
            events.push(CoreEvent::Spaces(spaces));
        }
        if let Some(rooms) = changed(&mut self.rooms, state.rooms) {
            events.push(CoreEvent::Rooms(rooms));
        }
        events
    }

    /// The rooms the UI was sent last with the counts `count` gives them, if that changes any.
    pub(crate) fn recount(&mut self, count: impl FnOnce(&mut [RoomSummary])) -> Option<CoreEvent> {
        let mut rooms = self.rooms.clone()?;
        count(&mut rooms);
        changed(&mut self.rooms, rooms).map(CoreEvent::Rooms)
    }

    /// The rooms the UI was sent last.
    pub(crate) fn rooms(&self) -> &[RoomSummary] {
        self.rooms.as_deref().unwrap_or_default()
    }

    pub(crate) fn spaces(&self) -> &[SpaceSummary] {
        self.spaces.as_deref().unwrap_or_default()
    }

    pub(crate) fn invites(&self) -> &[InviteSummary] {
        self.invites.as_deref().unwrap_or_default()
    }

    /// The UI was sent something else (empty lists on sign-out or after
    /// clearing the cache): the next room state goes out whole.
    pub(crate) fn forget(&mut self) {
        *self = Self::default();
    }
}

/// `next` if it differs from `last`, which then becomes `next`.
fn changed<T: Clone + PartialEq>(last: &mut Option<T>, next: T) -> Option<T> {
    if last.as_ref() == Some(&next) {
        return None;
    }
    *last = Some(next.clone());
    Some(next)
}

/// Whether the user is in the room that took the place of `room`. Both rooms
/// have to say so: anybody could name a room of ours.
pub(crate) fn is_replaced(client: &Client, room: &Room, joined_ids: &HashSet<OwnedRoomId>) -> bool {
    room.successor_room().is_some_and(|new| {
        joined_ids.contains(&new.room_id)
            && client
                .get_room(&new.room_id)
                .and_then(|new| new.predecessor_room())
                .is_some_and(|old| old.room_id == room.room_id())
    })
}

/// Whose last messages a build of the room list reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Previews {
    All,
    /// For the first list of a start, which must not wait for the others. The
    /// rows of a computer show the last message of direct chats only. Every
    /// other room has just its time meanwhile (see [`pending`]); a build with
    /// [`Previews::All`] has to follow.
    DirectChats,
}

impl Previews {
    fn reads(self, is_direct: bool) -> bool {
        self == Self::All || is_direct
    }
}

/// `reads` holds what earlier calls read of rooms that have not changed
/// since; pass an empty one to read everything. The unread counts are left to
/// [`count_unread`].
pub(crate) async fn load(
    client: &Client,
    reads: &mut RoomReads,
    retention: &crate::service::RetentionCache,
    previews: Previews,
) -> RoomState {
    let mut raw_spaces = Vec::new();
    let mut rooms = Vec::new();
    let mut successors = BTreeMap::new();
    let joined = client.joined_rooms();
    let joined_ids: HashSet<OwnedRoomId> = joined
        .iter()
        .map(|room| room.room_id().to_owned())
        .collect();
    reads.retain(|room_id| joined_ids.contains(room_id));
    reads.fetch_missing(&joined, retention, previews).await;
    let now_ms = retention::now_ms();
    for room in joined {
        let name = room_name(&room).await;
        if room.is_space() {
            let children = reads.space_children(&room).await;
            raw_spaces.push(RawSpace {
                id: room.room_id().to_string(),
                name,
                avatar_url: room.avatar_url().map(|url| url.to_string()),
                topic: room.topic().filter(|topic| !topic.trim().is_empty()),
                children: children.listed,
                removed: children.removed,
            });
            continue;
        }
        let is_replaced = is_replaced(client, &room, &joined_ids);
        if let Some(new) = room.successor_room() {
            successors.insert(room.room_id().to_string(), new.room_id.to_string());
        }
        let is_direct = direct::is_direct_chat(
            !room.direct_targets().is_empty(),
            room.active_members_count(),
        );
        // A group room left in `m.direct` keeps its own name and avatar.
        let (dm_user_id, member) = if is_direct {
            reads.dm_partner(&room).await
        } else {
            (None, MemberProfile::default())
        };
        rooms.push(RoomSummary {
            id: room.room_id().to_string(),
            name,
            is_direct,
            // Filled in when the list goes out, see `count_unread`.
            unread_notifications: 0,
            unread_highlights: 0,
            recency: room.recency_stamp().map(u64::from),
            parent_space_ids: Vec::new(),
            dm_user_id,
            dm_display_name: member.name,
            dm_avatar_url: member.avatar,
            avatar_url: room.avatar_url().map(|url| url.to_string()),
            // Filled in by the core, which holds the push rules.
            notification_level: Default::default(),
            topic: room.topic().filter(|topic| !topic.trim().is_empty()),
            member_count: room.joined_members_count(),
            is_encrypted: room.encryption_state().is_encrypted(),
            is_public: room.is_public().unwrap_or(false),
            is_call_room: is_call_room_type(
                room.room_type().map(|kind| kind.to_string()).as_deref(),
            ),
            is_favourite: room.is_favourite(),
            // Set by the core, which keeps the closed direct chats.
            is_closed: false,
            is_replaced,
            latest: reads.shown_latest(&room, now_ms).map(Box::new),
            alias: room.canonical_alias().map(|alias| alias.to_string()),
        });
    }

    let room_ids: HashSet<String> = rooms.iter().map(|room| room.id.clone()).collect();
    spaces::keep_places(
        &mut raw_spaces,
        |id| RoomId::parse(id).is_ok_and(|id| joined_ids.contains(&id)),
        &successors,
    );
    let spaces = spaces::build_spaces(raw_spaces, &room_ids);
    let mut parents: HashMap<&str, Vec<String>> = spaces::parent_spaces_of(&spaces);
    for room in &mut rooms {
        if let Some(mut ids) = parents.remove(room.id.as_str()) {
            ids.sort();
            room.parent_space_ids = ids;
        }
    }
    crate::service::sort_rooms(&mut rooms);
    RoomState {
        spaces,
        rooms,
        invites: invites(client.invited_rooms(), reads).await,
        left_rooms: left_rooms(client).await,
    }
}

/// Gives `rooms` the counts of this moment. Loading the list takes a while, and a room that is
/// read meanwhile must not get its old counts back.
pub(crate) fn count_unread(
    client: &Client,
    stale: &StaleServerCounts,
    local: &Mutex<LocalReads>,
    rooms: &mut [RoomSummary],
) {
    let mut local = local.lock().unwrap_or_else(PoisonError::into_inner);
    for summary in rooms {
        let room = RoomId::parse(&summary.id)
            .ok()
            .and_then(|id| client.get_room(&id))
            // Nobody finds what is unread in a room that is not listed.
            .filter(|_| !summary.is_replaced);
        let counts = room.map_or_else(BadgeCounts::default, |room| {
            let mut counts = RoomCounts::of(&room);
            counts.server = stale.in_force(room.room_id(), counts.server);
            let (server, client) = local.above(room.room_id(), &counts);
            select_counts(room.encryption_state().is_encrypted(), server, client)
        });
        summary.unread_notifications = counts.notifications;
        summary.unread_highlights = counts.highlights;
    }
}

/// What the homeserver says is unread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ServerCounts {
    pub notifications: u64,
    pub highlights: u64,
}

impl ServerCounts {
    const NONE: Self = Self {
        notifications: 0,
        highlights: 0,
    };
}

pub(crate) fn server_counts(room: &Room) -> ServerCounts {
    let counts = room.unread_notification_counts();
    ServerCounts {
        notifications: counts.notification_count,
        highlights: counts.highlight_count,
    }
}

pub(crate) fn client_counts(room: &Room) -> ClientCounts {
    ClientCounts {
        notifications: room.num_unread_notifications(),
        mentions: room.num_unread_mentions(),
    }
}

/// Server counts of rooms in the clear that are known to be out of date, see
/// [`stale_after_reading`]. Each entry holds until the server sends other
/// counts for its room.
#[derive(Default)]
pub(crate) struct StaleServerCounts(Mutex<HashMap<OwnedRoomId, ServerCounts>>);

impl StaleServerCounts {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<OwnedRoomId, ServerCounts>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers that the server's current counts of a room are out of date.
    pub(crate) fn mark(&self, room_id: &RoomId, counts: ServerCounts) {
        self.lock().insert(room_id.to_owned(), counts);
    }

    /// The server's counts of a room as far as they can be trusted.
    pub(crate) fn in_force(&self, room_id: &RoomId, server: ServerCounts) -> ServerCounts {
        let mut stale = self.lock();
        let Some(&known) = stale.get(room_id) else {
            return server;
        };
        // Only a change in the server counts tells us they are newer.
        if server == known {
            return ServerCounts::NONE;
        }
        stale.remove(room_id);
        server
    }

    pub(crate) fn clear(&self) {
        self.lock().clear();
    }
}

/// Whether a room in the clear that was just read entirely, threads included,
/// still has counts from the server that say otherwise, and which.
///
/// Reading a thread sends a receipt for that thread only. Synapse sends the
/// room's new counts after it, but tuwunel's sliding sync sends nothing for a
/// change that is only a receipt, so its last counts stay with the room until
/// the next event arrives. The client's own counts are up to date then, and
/// they are zero.
pub(crate) fn stale_after_reading(
    server: ServerCounts,
    client: ClientCounts,
) -> Option<ServerCounts> {
    let read = client.notifications == 0 && client.mentions == 0;
    let server_unread = server != ServerCounts::NONE;
    (read && server_unread).then_some(server)
}

/// What the SDK counted itself from the decrypted events, the push rules in
/// force when they arrived and the read receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClientCounts {
    pub notifications: u64,
    pub mentions: u64,
}

/// The counts a room's badge shows. `highlights` are the mentions, and they
/// are part of `notifications`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BadgeCounts {
    pub notifications: u64,
    pub highlights: u64,
}

/// Picks which counts a room's badge is made of, as Element and Cinny do
/// (matrix-js-sdk tracks them itself in encrypted rooms only).
///
/// The server cannot read an encrypted message. It counts every one as a
/// notification and never sees a mention, so a room set to "Mentions and
/// keywords" would show a badge for each message, or none for a mention. The
/// client counts from the decrypted events with the push rules, which also
/// puts the room's own level into the count: a muted room counts nothing, a
/// room on "Mentions and keywords" only its mentions and keywords. Rooms in
/// the clear take the larger of the server's and the client's counts: the
/// server's are exact and available before the SDK has loaded any events,
/// but Synapse's simplified sliding sync (MSC4186) reports 0 for every room,
/// so on Synapse only the client's count shows the badge.
pub(crate) fn select_counts(
    encrypted: bool,
    server: ServerCounts,
    client: ClientCounts,
) -> BadgeCounts {
    let (notifications, highlights) = if encrypted {
        (client.notifications, client.mentions)
    } else {
        (
            server.notifications.max(client.notifications),
            server.highlights.max(client.mentions),
        )
    };
    BadgeCounts {
        // A mention always notifies, even when a custom rule only highlights.
        notifications: notifications.max(highlights),
        highlights,
    }
}

/// Whether a room info update can have changed the unread counts: the event
/// cache reports new counts as a read receipt update, and a room marked unread
/// by hand is one of its own.
pub(crate) fn counts_may_have_changed(reasons: RoomInfoNotableUpdateReasons) -> bool {
    reasons.intersects(
        RoomInfoNotableUpdateReasons::READ_RECEIPT | RoomInfoNotableUpdateReasons::UNREAD_MARKER,
    )
}

/// Whether a room info update is about something the room list shows and no
/// sync response tells of: the counts and the last message are worked out
/// after it.
pub(crate) fn list_may_have_changed(reasons: RoomInfoNotableUpdateReasons) -> bool {
    counts_may_have_changed(reasons) || latest_may_have_changed(reasons)
}

fn latest_may_have_changed(reasons: RoomInfoNotableUpdateReasons) -> bool {
    reasons.contains(RoomInfoNotableUpdateReasons::LATEST_EVENT)
}

/// Most recent first.
async fn invites(mut rooms: Vec<Room>, reads: &mut RoomReads) -> Vec<InviteSummary> {
    let invited_ids: HashSet<&RoomId> = rooms.iter().map(|room| room.room_id()).collect();
    reads.retain_invites(|room_id| invited_ids.contains(room_id));
    rooms.sort_by_key(|room| std::cmp::Reverse(room.recency_stamp().map(u64::from)));
    let mut invites = Vec::with_capacity(rooms.len());
    for room in rooms {
        invites.push(reads.invite(&room).await);
    }
    invites
}

/// The second value is false if the store failed to answer, so the summary
/// may lack something.
async fn read_invite(room: &Room) -> (InviteSummary, bool) {
    let details = room.invite_details().await.ok();
    let inviter = details
        .as_ref()
        .and_then(|details| details.inviter.as_ref());
    // A stripped invite can lack the inviter's member event. Show what
    // we have, but retry on the next rebuild if that data becomes available.
    let mut complete = inviter.is_some();
    let kind = if room.is_space() {
        InviteKind::Space
    } else {
        match room.is_direct().await {
            Ok(true) => InviteKind::DirectMessage,
            Ok(false) => InviteKind::Room,
            Err(_) => {
                complete = false;
                InviteKind::Room
            }
        }
    };
    let mut avatar_url = room.avatar_url().map(|url| url.to_string());
    if avatar_url.is_none() && kind == InviteKind::DirectMessage {
        avatar_url = inviter
            .and_then(|inviter| inviter.avatar_url())
            .map(|url| url.to_string());
    }
    let name = read_room_name(room).await;
    complete &= name.is_some();
    let summary = InviteSummary {
        room_id: room.room_id().to_string(),
        name: name.unwrap_or_else(|| room.room_id().to_string()),
        avatar_url,
        kind,
        inviter_id: details
            .as_ref()
            .map(|details| details.inviter_id.to_string()),
        inviter_name: crate::visible_text::clean_name(
            inviter.and_then(|inviter| inviter.display_name()),
        ),
    };
    (summary, complete)
}

/// Left and banned rooms, by name.
async fn left_rooms(client: &Client) -> Vec<LeftRoomSummary> {
    let mut left = Vec::new();
    for room in client.rooms() {
        let banned = match room.state() {
            Membership::Left => false,
            Membership::Banned => true,
            _ => continue,
        };
        left.push(LeftRoomSummary {
            room_id: room.room_id().to_string(),
            name: room_name(&room).await,
            avatar_url: room.avatar_url().map(|url| url.to_string()),
            banned,
        });
    }
    left.sort_by_cached_key(|room| (room.name.to_lowercase(), room.room_id.clone()));
    left
}

pub(crate) async fn room_name(room: &Room) -> String {
    read_room_name(room)
        .await
        .unwrap_or_else(|| room.room_id().to_string())
}

/// Keep a fallback from becoming the cached name if reading the store failed.
async fn read_room_name(room: &Room) -> Option<String> {
    let name = match room.cached_display_name() {
        Some(name) => name.to_string(),
        None => room.display_name().await.ok()?.to_string(),
    };
    crate::visible_text::clean_name(Some(&name))
}

pub(crate) async fn space_children(space: &Room) -> Vec<ChildOrder> {
    read_space_children(space).await.unwrap_or_default()
}

/// `None` on a store error.
pub(crate) async fn read_space_children(space: &Room) -> Option<Vec<ChildOrder>> {
    Some(read_children(space).await?.listed)
}

/// What the `m.space.child` events of a space say.
#[derive(Clone, Default)]
struct SpaceChildren {
    listed: Vec<ChildOrder>,
    /// Those with an event that lists them no more.
    removed: Vec<String>,
}

fn state_key(event: &RawSyncOrStrippedState<SpaceChildEventContent>) -> Option<String> {
    match event {
        RawSyncOrStrippedState::Sync(raw) => raw.get_field("state_key").ok()?,
        RawSyncOrStrippedState::Stripped(raw) => raw.get_field("state_key").ok()?,
    }
}

/// `None` on a store error.
async fn read_children(space: &Room) -> Option<SpaceChildren> {
    let events = space
        .get_state_events_static::<SpaceChildEventContent>()
        .await
        .ok()?;
    let mut children = SpaceChildren::default();
    for event in events {
        match event.deserialize() {
            Ok(SyncOrStrippedState::Sync(SyncStateEvent::Original(e)))
                if !e.content.via.is_empty() =>
            {
                children.listed.push(ChildOrder {
                    id: e.state_key.to_string(),
                    order: e.content.order.as_ref().map(|o| o.as_str().to_owned()),
                    sent: u64::from(e.origin_server_ts.0),
                });
            }
            // An event without `via` is how a child gets removed.
            _ => children.removed.extend(state_key(&event)),
        }
    }
    Some(children)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MemberProfile {
    name: Option<String>,
    avatar: Option<String>,
}

/// What [`load`] reads from the store per room and what only changes with the
/// room's own state: the partner of a direct chat, the children of a space
/// and what an invite says. The room list is rebuilt after every sync response,
/// typing notices and read receipts included. Reading these for every room
/// took nearly all of that time.
///
/// Every store write of a room's member or state events (sync, loading the
/// member list) sends a sync room update or a room info update for that room;
/// the room is [forgotten](Self::forget) then and read again, unless the
/// update says that it brought neither ([`state_may_have_changed`],
/// [`members_may_have_changed`]).
#[derive(Default)]
pub(crate) struct RoomReads {
    /// The other person of a direct chat and their local profile in it.
    dm_partners: HashMap<OwnedRoomId, (OwnedUserId, MemberProfile)>,
    space_children: HashMap<OwnedRoomId, SpaceChildren>,
    latest: HashMap<OwnedRoomId, Latest>,
    invites: HashMap<OwnedRoomId, InviteSummary>,
    /// Cached sender display names for room-list previews, cleared whenever a
    /// room's state or membership changes.
    sender_names: HashMap<(OwnedRoomId, OwnedUserId), Option<String>>,
}

/// The last message of a room as it was read.
#[derive(Clone, Default)]
struct Latest {
    message: Option<LatestMessage>,
    /// What to ask the SDK about its mark with, if it came with one.
    marked: Option<Key>,
    /// The age at which the room's messages are hidden, as far as it is known.
    hide_after: Option<u64>,
}

/// Reads the last message from what the SDK keeps of the room in memory, and
/// its sender's name, where a row says it, from the store. Only for a message
/// that is not encrypted, or that came with a mark, more has to be read.
async fn read_latest(
    room: &Room,
    retention: &crate::service::RetentionCache,
    cached_sender: Option<Option<String>>,
) -> (Latest, Option<(OwnedUserId, Option<String>)>) {
    let event = room.latest_event();
    let Some((mut message, sender)) = latest_message::read(&event, room.own_user_id()) else {
        return (Latest::default(), None);
    };
    let mut marked = None;
    if let LatestEventValue::Remote(event) = &event {
        let known = trust::known(room, event).await;
        message.trust = known.ask(room).await;
        if let trust::Known::Marked(key) = known {
            marked = Some(key);
        }
    }
    let is_direct = direct::is_direct_chat(dm_target(room).is_some(), room.active_members_count());
    let mut learned_sender = None;
    if !message.own && !is_direct {
        let name = match cached_sender {
            Some(name) => name,
            None => {
                let name = member_display_name(room, &sender).await;
                learned_sender = Some((sender.clone(), name.clone()));
                name
            }
        };
        message.sender_name = Some(name.unwrap_or_else(|| sender.localpart().to_owned()));
    }
    (
        Latest {
            message: Some(message),
            marked,
            hide_after: retention.known_hide_after(room).await,
        },
        learned_sender,
    )
}

/// What a row holds of a last message that is not read yet: when it was sent,
/// which orders the rows of a phone, and nothing to show. Its words have to
/// wait for the retention setting, which may hide the message, and for its
/// mark.
fn pending(message: LatestMessage) -> LatestMessage {
    LatestMessage {
        own: false,
        sender_name: None,
        at_ms: message.at_ms,
        text: PreviewText::Written(String::new()),
        failed: false,
        trust: None,
    }
}

/// How many rooms are read from the store at the same time.
const CONCURRENT_READS: usize = 8;

/// Whether a sync response for a room can have changed its state or members.
/// Most bring only messages, receipts or typing notices.
pub(crate) fn state_may_have_changed(update: &JoinedRoomUpdate) -> bool {
    let state = match &update.state {
        State::Before(events) | State::After(events) => events,
    };
    // After a gap anything may have happened.
    update.timeline.limited
        || !state.is_empty()
        || update.timeline.events.iter().any(|event| {
            // Only state events have a state key, usually an empty one. An
            // event that cannot be read counts as one.
            !matches!(event.raw().get_field::<String>("state_key"), Ok(None))
        })
}

/// Whether a room info update can come with a change of the room's members or
/// state: not one that is only about messages and reading them.
pub(crate) fn members_may_have_changed(reasons: RoomInfoNotableUpdateReasons) -> bool {
    let messages = RoomInfoNotableUpdateReasons::RECENCY_STAMP
        | RoomInfoNotableUpdateReasons::LATEST_EVENT
        | RoomInfoNotableUpdateReasons::READ_RECEIPT
        | RoomInfoNotableUpdateReasons::UNREAD_MARKER;
    reasons.is_empty() || !messages.contains(reasons)
}

impl RoomReads {
    /// Reads what is not known of `rooms`, several at a time: at the start
    /// that is every direct chat and every space, and the room list waits for
    /// all of them. Last messages, spaces and partners do not depend on each
    /// other and are read side by side.
    async fn fetch_missing(
        &mut self,
        rooms: &[Room],
        retention: &crate::service::RetentionCache,
        previews: Previews,
    ) {
        let mut changed = Vec::new();
        let mut spaces = Vec::new();
        let mut partners = Vec::new();
        for room in rooms {
            if room.is_space() {
                if !self.space_children.contains_key(room.room_id()) {
                    spaces.push(room.clone());
                }
                continue;
            }
            let is_direct = direct::is_direct_chat(
                !room.direct_targets().is_empty(),
                room.active_members_count(),
            );
            if previews.reads(is_direct) && !self.latest.contains_key(room.room_id()) {
                let cached_sender = latest_message::read(&room.latest_event(), room.own_user_id())
                    .filter(|(message, _)| !message.own && !is_direct)
                    .and_then(|(_, sender)| {
                        self.sender_names
                            .get(&(room.room_id().to_owned(), sender))
                            .cloned()
                    });
                changed.push((room.clone(), cached_sender));
            }
            if let Some(user) = dm_target(room)
                && self.partner_profile(room.room_id(), &user).is_none()
            {
                partners.push((room.clone(), user));
            }
        }
        let latest = stream::iter(changed)
            .map(|(room, cached_sender)| async move {
                let (latest, learned) = read_latest(&room, retention, cached_sender).await;
                (room.room_id().to_owned(), latest, learned)
            })
            .buffer_unordered(CONCURRENT_READS)
            .collect::<Vec<_>>();
        // A store error is not kept: the next rebuild tries again.
        let children = stream::iter(spaces)
            .map(|space| async move {
                let children = read_children(&space).await?;
                Some((space.room_id().to_owned(), children))
            })
            .buffer_unordered(CONCURRENT_READS)
            .filter_map(std::future::ready)
            .collect::<Vec<_>>();
        let profiles = stream::iter(partners)
            .map(|(room, user)| async move {
                let profile = read_member_profile(&room, &user).await.ok()?;
                Some((room.room_id().to_owned(), (user, profile)))
            })
            .buffer_unordered(CONCURRENT_READS)
            .filter_map(std::future::ready)
            .collect::<Vec<_>>();
        let (latest, children, profiles) =
            futures_util::future::join3(latest, children, profiles).await;
        for (room_id, entry, learned) in latest {
            if let Some((sender, name)) = learned {
                self.sender_names.insert((room_id.clone(), sender), name);
            }
            self.latest.insert(room_id, entry);
        }
        self.space_children.extend(children);
        self.dm_partners.extend(profiles);
    }

    /// The room changed: it is read again next time.
    pub(crate) fn forget(&mut self, room_id: &RoomId) {
        self.dm_partners.remove(room_id);
        self.space_children.remove(room_id);
        self.latest.remove(room_id);
        self.invites.remove(room_id);
        self.sender_names.retain(|(id, _), _| id != room_id);
    }

    /// Takes in a room info update: what it may have changed is read again.
    pub(crate) fn apply_info(&mut self, room_id: &RoomId, reasons: RoomInfoNotableUpdateReasons) {
        if members_may_have_changed(reasons) {
            self.forget(room_id);
        } else if latest_may_have_changed(reasons) {
            self.latest.remove(room_id);
        }
    }

    /// Something changed about who sent messages: those with a mark that may
    /// be another now are read again. Returns whether there are any.
    pub(crate) fn trust_changed(&mut self, changed: &Changed) -> bool {
        let before = self.latest.len();
        self.latest.retain(|_, latest| {
            !latest
                .marked
                .as_ref()
                .is_some_and(|key| changed.concerns(key))
        });
        self.latest.len() < before
    }

    /// What a row shows of the last message: what was read of it, or, if that
    /// is still to come, what is [`pending`].
    fn shown_latest(&self, room: &Room, now_ms: u64) -> Option<LatestMessage> {
        if self.latest.contains_key(room.room_id()) {
            return self.latest(room.room_id(), now_ms);
        }
        let (message, _) = latest_message::read(&room.latest_event(), room.own_user_id())?;
        Some(pending(message))
    }

    /// The last message of a room, unless it is older than the room keeps
    /// its messages.
    fn latest(&self, room_id: &RoomId, now_ms: u64) -> Option<LatestMessage> {
        let latest = self.latest.get(room_id)?;
        let cutoff = retention::cutoff(now_ms, latest.hide_after);
        latest
            .message
            .clone()
            .filter(|message| !retention::is_expired(message.at_ms, cutoff))
    }

    /// Anything may have changed (updates were missed): everything is read
    /// again next time.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Keeps the rooms `keep` says yes to, dropping rooms left since.
    fn retain(&mut self, mut keep: impl FnMut(&RoomId) -> bool) {
        self.dm_partners.retain(|room_id, _| keep(room_id));
        self.space_children.retain(|room_id, _| keep(room_id));
        self.latest.retain(|room_id, _| keep(room_id));
        self.sender_names.retain(|(room_id, _), _| keep(room_id));
    }

    /// Keep pending invites independently of the joined rooms.
    fn retain_invites(&mut self, mut invited: impl FnMut(&RoomId) -> bool) {
        self.invites.retain(|room_id, _| invited(room_id));
    }

    async fn invite(&mut self, room: &Room) -> InviteSummary {
        if let Some(invite) = self.known_invite(room.room_id()) {
            return invite;
        }
        let (invite, complete) = read_invite(room).await;
        self.keep_invite(room.room_id(), &invite, complete);
        invite
    }

    fn known_invite(&self, room_id: &RoomId) -> Option<InviteSummary> {
        self.invites.get(room_id).cloned()
    }

    /// A summary that lacks something after a store error is not kept: the
    /// next rebuild tries again.
    fn keep_invite(&mut self, room_id: &RoomId, invite: &InviteSummary, complete: bool) {
        if complete {
            self.invites.insert(room_id.to_owned(), invite.clone());
        }
    }

    /// The profile of `user` in `room`, if it was read since the room
    /// last changed. `None` means it has to be read.
    fn partner_profile(&self, room_id: &RoomId, user: &UserId) -> Option<MemberProfile> {
        let (known, member) = self.dm_partners.get(room_id)?;
        (known == user).then(|| member.clone())
    }

    /// The single other person of a direct chat, if there is exactly one.
    async fn dm_partner(&mut self, room: &Room) -> (Option<String>, MemberProfile) {
        let Some(user) = dm_target(room) else {
            return (None, MemberProfile::default());
        };
        let user = user.as_ref();
        // `m.direct` is account data, not room state: a new partner is read
        // even if the room did not change.
        let member = match self.partner_profile(room.room_id(), user) {
            Some(profile) => profile,
            // A store error is not kept: the next rebuild tries again.
            None => match read_member_profile(room, user).await {
                Ok(profile) => {
                    self.dm_partners.insert(
                        room.room_id().to_owned(),
                        (user.to_owned(), profile.clone()),
                    );
                    profile
                }
                Err(_) => MemberProfile::default(),
            },
        };
        (Some(user.to_string()), member)
    }

    async fn space_children(&mut self, space: &Room) -> SpaceChildren {
        if let Some(children) = self.space_children.get(space.room_id()) {
            return children.clone();
        }
        // A store error is not kept: the next rebuild tries again.
        let Some(children) = read_children(space).await else {
            return SpaceChildren::default();
        };
        self.space_children
            .insert(space.room_id().to_owned(), children.clone());
        children
    }
}

/// The other person of a direct chat, if there is exactly one.
fn dm_target(room: &Room) -> Option<OwnedUserId> {
    let targets = room.direct_targets();
    let mut users = targets.iter().filter_map(|target| target.as_user_id());
    match (users.next(), users.next()) {
        (Some(user), None) => Some(user.to_owned()),
        _ => None,
    }
}

/// Read just the two records behind RoomMember::display_name. In particular,
/// rebuilding the room list need not read power levels, ambiguity maps and
/// ignored users for every DM. Require the membership event as the SDK does.
pub(crate) async fn member_display_name(room: &Room, user: &UserId) -> Option<String> {
    let name = read_member_profile(room, user).await.ok()?.name;
    crate::visible_text::clean_name(name.as_deref())
}

// A missing profile is cacheable. A failed read or malformed event is not.
async fn read_member_profile(room: &Room, user: &UserId) -> anyhow::Result<MemberProfile> {
    let client = room.client();
    let store = client.state_store();
    let (event, profile) = futures_util::future::try_join(
        store.get_member_event(room.room_id(), user),
        store.get_profile(room.room_id(), user),
    )
    .await?;
    let Some(event) = event else {
        return Ok(MemberProfile::default());
    };
    let event = event.deserialize()?;
    // A cleared field must not revive the old event value.
    Ok(match profile {
        Some(profile) => MemberProfile {
            name: profile.content.displayname,
            avatar: profile.content.avatar_url.map(|url| url.to_string()),
        },
        None => MemberProfile {
            name: event.displayname_value().map(str::to_owned),
            avatar: event.avatar_url().map(ToString::to_string),
        },
    })
}

/// The room type of rooms made for calls (MSC3417), from `m.room.create`.
pub(crate) const CALL_ROOM_TYPE: &str = "org.matrix.msc3417.call";

pub(crate) fn is_call_room_type(room_type: Option<&str>) -> bool {
    room_type == Some(CALL_ROOM_TYPE)
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_msc3417_type_makes_a_call_room() {
        assert!(super::is_call_room_type(Some("org.matrix.msc3417.call")));
        assert!(!super::is_call_room_type(Some("m.space")));
        assert!(!super::is_call_room_type(Some("io.element.video")));
        assert!(!super::is_call_room_type(None));
    }

    use matrix_sdk::deserialized_responses::TimelineEvent;
    use matrix_sdk::ruma::serde::Raw;

    use super::*;

    #[test]
    fn local_avatar_bridges_profile_loading_but_not_removal() {
        let mut room = RoomSummary {
            is_direct: true,
            dm_avatar_url: Some("mxc://x/local".into()),
            ..Default::default()
        };
        let mut profile = crate::profile::UserProfile::default();
        assert_eq!(room.partner_avatar(None), Some("mxc://x/local"));
        assert_eq!(room.partner_avatar(Some(&profile)), Some("mxc://x/local"));
        profile.matrix_loaded = true;
        assert_eq!(room.partner_avatar(Some(&profile)), None);
        profile.avatar_url = Some("mxc://x/new".into());
        assert_eq!(room.partner_avatar(Some(&profile)), Some("mxc://x/new"));
        room.is_direct = false;
        assert_eq!(room.partner_avatar(Some(&profile)), None);
    }

    fn reads_of(rooms: &[(&str, &str, Option<&str>)]) -> RoomReads {
        let mut reads = RoomReads::default();
        for (room, user, name) in rooms {
            let room = RoomId::parse(*room).unwrap();
            reads.dm_partners.insert(
                room.clone(),
                (
                    UserId::parse(*user).unwrap(),
                    MemberProfile {
                        name: name.map(str::to_owned),
                        avatar: Some("mxc://x/avatar".into()),
                    },
                ),
            );
            reads.space_children.insert(room, SpaceChildren::default());
        }
        reads
    }

    #[test]
    fn a_dm_partner_is_kept_until_the_room_changes() {
        let room = RoomId::parse("!dm:x.org").unwrap();
        let alice = UserId::parse("@alice:x.org").unwrap();
        let bob = UserId::parse("@bob:x.org").unwrap();
        let mut reads = reads_of(&[("!dm:x.org", "@alice:x.org", Some("Alice"))]);
        assert_eq!(
            reads.partner_profile(&room, &alice),
            Some(MemberProfile {
                name: Some("Alice".into()),
                avatar: Some("mxc://x/avatar".into())
            })
        );
        // `m.direct` names someone else now.
        assert_eq!(reads.partner_profile(&room, &bob), None);
        reads.forget(&room);
        assert_eq!(reads.partner_profile(&room, &alice), None);
        assert!(!reads.space_children.contains_key(&room));
    }

    #[test]
    fn a_partner_without_a_name_is_kept_as_such() {
        let room = RoomId::parse("!dm:x.org").unwrap();
        let alice = UserId::parse("@alice:x.org").unwrap();
        let reads = reads_of(&[("!dm:x.org", "@alice:x.org", None)]);
        assert_eq!(
            reads.partner_profile(&room, &alice),
            Some(MemberProfile {
                name: None,
                avatar: Some("mxc://x/avatar".into())
            })
        );
    }

    #[test]
    fn forgetting_one_room_keeps_the_others() {
        let mut reads = reads_of(&[
            ("!a:x.org", "@alice:x.org", Some("Alice")),
            ("!b:x.org", "@bob:x.org", Some("Bob")),
        ]);
        reads.forget(&RoomId::parse("!a:x.org").unwrap());
        let b = RoomId::parse("!b:x.org").unwrap();
        let bob = UserId::parse("@bob:x.org").unwrap();
        assert_eq!(
            reads
                .partner_profile(&b, &bob)
                .and_then(|member| member.name)
                .as_deref(),
            Some("Bob")
        );
        assert!(reads.space_children.contains_key(&b));
        assert_eq!(reads.dm_partners.len(), 1);
        reads.clear();
        assert!(reads.dm_partners.is_empty() && reads.space_children.is_empty());
    }

    fn joined(state: usize, events: &[&str], limited: bool) -> JoinedRoomUpdate {
        let raw = |json: &str| Raw::from_json_string(json.to_owned()).expect("json");
        let mut update = JoinedRoomUpdate {
            state: State::After(
                (0..state)
                    .map(|_| raw(r#"{"state_key":""}"#).cast_unchecked())
                    .collect(),
            ),
            ..Default::default()
        };
        update.timeline.limited = limited;
        update.timeline.events = events
            .iter()
            .map(|json| TimelineEvent::from_plaintext(raw(json)))
            .collect();
        update
    }

    #[test]
    fn messages_leave_what_was_read_of_a_room() {
        const MESSAGE: &str = r#"{"type":"m.room.message","content":{"body":"hi"}}"#;
        const JOIN: &str = r#"{"type":"m.room.member","state_key":"@a:x.org","content":{}}"#;
        const NAME: &str = r#"{"type":"m.room.name","state_key":"","content":{}}"#;
        assert!(!state_may_have_changed(&joined(0, &[], false)));
        assert!(!state_may_have_changed(&joined(
            0,
            &[MESSAGE, MESSAGE],
            false
        )));
        assert!(state_may_have_changed(&joined(0, &[MESSAGE, JOIN], false)));
        assert!(state_may_have_changed(&joined(0, &[NAME], false)));
        assert!(state_may_have_changed(&joined(1, &[MESSAGE], false)));
        assert!(state_may_have_changed(&joined(0, &[MESSAGE], true)));
    }

    #[test]
    fn room_info_about_messages_leaves_what_was_read_of_a_room() {
        use RoomInfoNotableUpdateReasons as Reasons;
        assert!(!members_may_have_changed(Reasons::READ_RECEIPT));
        assert!(!members_may_have_changed(
            Reasons::LATEST_EVENT | Reasons::RECENCY_STAMP
        ));
        assert!(members_may_have_changed(
            Reasons::LATEST_EVENT | Reasons::DISPLAY_NAME
        ));
        assert!(members_may_have_changed(Reasons::NONE));
        assert!(members_may_have_changed(Reasons::empty()));
    }

    fn latest(text: &str, at_ms: u64, hide_after: Option<u64>) -> Latest {
        Latest {
            message: Some(LatestMessage {
                own: false,
                sender_name: None,
                at_ms,
                text: crate::PreviewText::Written(text.into()),
                failed: false,
                trust: None,
            }),
            marked: None,
            hide_after,
        }
    }

    #[test]
    fn a_first_list_reads_the_last_messages_of_direct_chats_only() {
        assert!(Previews::DirectChats.reads(true));
        assert!(!Previews::DirectChats.reads(false));
        assert!(Previews::All.reads(true));
        assert!(Previews::All.reads(false));
    }

    #[test]
    fn a_pending_message_has_its_time_and_nothing_to_show() {
        let read = LatestMessage {
            own: true,
            sender_name: Some("Ada".into()),
            at_ms: 120_000,
            text: PreviewText::Written("secret".into()),
            failed: true,
            trust: Some(trust::TrustWarning {
                severity: trust::TrustSeverity::Red,
                reason: trust::TrustReason::UnsignedDevice,
            }),
        };
        assert_eq!(
            pending(read),
            LatestMessage {
                own: false,
                sender_name: None,
                at_ms: 120_000,
                text: PreviewText::Written(String::new()),
                failed: false,
                trust: None,
            }
        );
    }

    #[test]
    fn only_marks_that_can_have_changed_are_read_again() {
        let user = |id: &str| UserId::parse(id).unwrap();
        let marked = |id: &str| Latest {
            marked: Some(Key {
                sender: user(id),
                session: "session".into(),
                came_with: trust::TrustWarning {
                    severity: trust::TrustSeverity::Red,
                    reason: trust::TrustReason::UnsignedDevice,
                },
            }),
            ..latest("hi", 0, None)
        };
        let read = || {
            let latest = [
                ("!a:x.org", marked("@ada:x.org")),
                ("!b:x.org", marked("@bob:x.org")),
                ("!c:x.org", latest("hi", 0, None)),
            ];
            RoomReads {
                latest: latest
                    .map(|(room, latest)| (RoomId::parse(room).unwrap(), latest))
                    .into(),
                ..Default::default()
            }
        };
        let left = |reads: &RoomReads| {
            let mut left: Vec<_> = reads.latest.keys().map(ToString::to_string).collect();
            left.sort();
            left
        };

        let mut reads = read();
        let changed = |id: &str| Changed::Users([user(id)].into());
        assert!(!reads.trust_changed(&changed("@mia:x.org")));
        assert_eq!(left(&reads).len(), 3);
        assert!(reads.trust_changed(&changed("@ada:x.org")));
        assert_eq!(left(&reads), ["!b:x.org", "!c:x.org"]);
        assert!(read().trust_changed(&Changed::Everyone));
        let mut reads = read();
        reads.trust_changed(&Changed::Everyone);
        assert_eq!(left(&reads), ["!c:x.org"]);
    }

    #[test]
    fn a_new_last_message_is_read_again_and_the_partner_is_not() {
        use RoomInfoNotableUpdateReasons as Reasons;
        let room = RoomId::parse("!dm:x.org").unwrap();
        let mut reads = reads_of(&[("!dm:x.org", "@alice:x.org", Some("Alice"))]);
        reads.latest.insert(room.clone(), latest("hi", 0, None));
        reads.apply_info(&room, Reasons::READ_RECEIPT);
        assert!(reads.latest.contains_key(&room));
        reads.apply_info(&room, Reasons::LATEST_EVENT);
        assert!(!reads.latest.contains_key(&room));
        assert!(reads.dm_partners.contains_key(&room));
        // Its sender may have another name.
        reads.latest.insert(room.clone(), latest("hi", 0, None));
        reads.apply_info(&room, Reasons::MEMBERSHIP);
        assert!(!reads.latest.contains_key(&room));
        assert!(!reads.dm_partners.contains_key(&room));

        assert!(list_may_have_changed(Reasons::LATEST_EVENT));
        assert!(list_may_have_changed(Reasons::READ_RECEIPT));
        assert!(!list_may_have_changed(Reasons::RECENCY_STAMP));
    }

    #[test]
    fn an_expired_last_message_is_not_shown() {
        let room = RoomId::parse("!a:x.org").unwrap();
        let mut reads = RoomReads::default();
        reads
            .latest
            .insert(room.clone(), latest("hi", 1_000, Some(500)));
        assert!(reads.latest(&room, 1_400).is_some());
        assert!(reads.latest(&room, 1_600).is_none());
        reads.latest.insert(room.clone(), latest("hi", 1_000, None));
        assert!(reads.latest(&room, u64::MAX).is_some());
    }

    #[test]
    fn rooms_left_since_are_dropped() {
        let mut reads = reads_of(&[
            ("!a:x.org", "@alice:x.org", None),
            ("!b:x.org", "@bob:x.org", None),
        ]);
        reads.retain(|room_id| room_id.as_str() == "!b:x.org");
        let left: Vec<_> = reads.dm_partners.keys().map(|id| id.as_str()).collect();
        assert_eq!(left, ["!b:x.org"]);
        let left: Vec<_> = reads.space_children.keys().map(|id| id.as_str()).collect();
        assert_eq!(left, ["!b:x.org"]);
    }

    fn invite(name: &str) -> InviteSummary {
        InviteSummary {
            room_id: "!inv:x.org".into(),
            name: name.into(),
            avatar_url: None,
            kind: InviteKind::Room,
            inviter_id: None,
            inviter_name: None,
        }
    }

    #[test]
    fn incomplete_invites_are_read_again() {
        let room = RoomId::parse("!inv:x.org").unwrap();
        let mut reads = RoomReads::default();
        reads.keep_invite(&room, &invite("Unknown"), false);
        assert!(reads.known_invite(&room).is_none());
        reads.keep_invite(&room, &invite("Tea"), true);
        assert_eq!(reads.known_invite(&room), Some(invite("Tea")));
    }

    #[test]
    fn an_invite_is_kept_until_its_room_changes_or_it_is_answered() {
        use RoomInfoNotableUpdateReasons as Reasons;
        let room = RoomId::parse("!inv:x.org").unwrap();
        let mut reads = RoomReads::default();
        let keep = |reads: &mut RoomReads| {
            reads.invites.insert(room.clone(), invite("Tea"));
        };
        keep(&mut reads);
        // Not joined, and kept all the same.
        reads.retain(|_| false);
        reads.retain_invites(|id| id == room);
        reads.apply_info(&room, Reasons::READ_RECEIPT | Reasons::RECENCY_STAMP);
        reads.apply_info(&room, Reasons::LATEST_EVENT);
        assert!(reads.invites.contains_key(&room));
        for reasons in [Reasons::MEMBERSHIP, Reasons::DISPLAY_NAME, Reasons::NONE] {
            keep(&mut reads);
            reads.apply_info(&room, reasons);
            assert!(reads.invites.is_empty(), "{reasons:?}");
        }
        keep(&mut reads);
        reads.forget(&room);
        assert!(reads.invites.is_empty());
        // Accepted: joined now, no longer invited.
        keep(&mut reads);
        reads.retain_invites(|_| false);
        assert!(reads.invites.is_empty());
        keep(&mut reads);
        reads.clear();
        assert!(reads.invites.is_empty());
    }

    fn state(rooms: &[(&str, u64)]) -> RoomState {
        RoomState {
            spaces: Vec::new(),
            rooms: rooms
                .iter()
                .map(|(id, unread)| RoomSummary {
                    id: (*id).to_owned(),
                    unread_notifications: *unread,
                    ..Default::default()
                })
                .collect(),
            invites: Vec::new(),
            left_rooms: Vec::new(),
        }
    }

    fn kinds(events: &[CoreEvent]) -> Vec<&'static str> {
        events
            .iter()
            .map(|event| match event {
                CoreEvent::Invites(_) => "invites",
                CoreEvent::LeftRooms(_) => "left",
                CoreEvent::Spaces(_) => "spaces",
                CoreEvent::Rooms(_) => "rooms",
                _ => "other",
            })
            .collect()
    }

    #[test]
    fn the_room_state_goes_out_whole_once_then_only_what_changed() {
        let mut echo = RoomStateEcho::default();
        assert_eq!(
            kinds(&echo.changes(state(&[("!a:x", 0)]))),
            ["invites", "left", "spaces", "rooms"]
        );
        // A sync that changes nothing in the lists sends nothing.
        assert!(echo.changes(state(&[("!a:x", 0)])).is_empty());
        // A new unread message changes the rooms only.
        let events = echo.changes(state(&[("!a:x", 1)]));
        assert_eq!(kinds(&events), ["rooms"]);
        let CoreEvent::Rooms(rooms) = &events[0] else {
            unreachable!()
        };
        assert_eq!(rooms[0].unread_notifications, 1);
        assert!(echo.changes(state(&[("!a:x", 1)])).is_empty());
        // After the UI was sent empty lists, everything goes out again.
        echo.forget();
        assert_eq!(kinds(&echo.changes(state(&[("!a:x", 1)]))).len(), 4);
    }

    #[test]
    fn new_counts_go_out_without_the_rest_of_the_list() {
        let read = |rooms: &mut [RoomSummary]| rooms[0].unread_notifications = 0;
        let mut echo = RoomStateEcho::default();
        // The UI has no list yet: the first one will have the right counts.
        assert!(echo.recount(read).is_none());
        echo.changes(state(&[("!a:x", 2), ("!b:x", 1)]));
        let Some(CoreEvent::Rooms(rooms)) = echo.recount(read) else {
            panic!("the counts changed");
        };
        let counts: Vec<_> = rooms.iter().map(|room| room.unread_notifications).collect();
        assert_eq!(counts, [0, 1]);
        assert!(echo.recount(read).is_none());
        // What is loaded next is compared with that.
        assert!(echo.changes(state(&[("!a:x", 0), ("!b:x", 1)])).is_empty());
    }

    const SERVER: ServerCounts = ServerCounts {
        notifications: 5,
        highlights: 1,
    };

    fn client(notifications: u64, mentions: u64) -> ClientCounts {
        ClientCounts {
            notifications,
            mentions,
        }
    }

    fn badge(notifications: u64, highlights: u64) -> BadgeCounts {
        BadgeCounts {
            notifications,
            highlights,
        }
    }

    #[test]
    fn server_counts_go_stale_only_when_the_client_counts_nothing() {
        assert_eq!(stale_after_reading(SERVER, client(0, 0)), Some(SERVER));
        assert_eq!(stale_after_reading(SERVER, client(1, 0)), None);
        assert_eq!(stale_after_reading(SERVER, client(0, 1)), None);
        // Synapse's simplified sliding sync sends no counts: nothing to hide.
        assert_eq!(stale_after_reading(ServerCounts::NONE, client(0, 0)), None);
    }

    #[test]
    fn stale_server_counts_hold_until_the_server_sends_others() {
        let room = matrix_sdk::ruma::room_id!("!room:example.org");
        let other = matrix_sdk::ruma::room_id!("!other:example.org");
        let stale = StaleServerCounts::default();
        stale.mark(room, SERVER);
        assert_eq!(stale.in_force(room, SERVER), ServerCounts::NONE);
        assert_eq!(stale.in_force(other, SERVER), SERVER);
        // The badge of the read room goes away.
        assert_eq!(
            select_counts(false, stale.in_force(room, SERVER), client(0, 0)),
            badge(0, 0)
        );
        // A new message: the server's counts are trusted again, also if they
        // later come back to the old values.
        let newer = ServerCounts {
            notifications: 1,
            highlights: 0,
        };
        assert_eq!(stale.in_force(room, newer), newer);
        assert_eq!(stale.in_force(room, SERVER), SERVER);
    }

    #[test]
    fn rooms_in_the_clear_keep_the_servers_counts() {
        assert_eq!(select_counts(false, SERVER, client(0, 0)), badge(5, 1));
        assert_eq!(select_counts(false, SERVER, client(2, 0)), badge(5, 1));
    }

    #[test]
    fn rooms_in_the_clear_fall_back_to_the_clients_counts() {
        // Synapse's simplified sliding sync reports no counts at all.
        let none = ServerCounts {
            notifications: 0,
            highlights: 0,
        };
        assert_eq!(select_counts(false, none, client(9, 4)), badge(9, 4));
        assert_eq!(select_counts(false, SERVER, client(9, 4)), badge(9, 4));
    }

    #[test]
    fn encrypted_rooms_use_the_clients_counts() {
        // The server flags every message and misses the mention.
        let server = ServerCounts {
            notifications: 7,
            highlights: 0,
        };
        assert_eq!(select_counts(true, server, client(1, 1)), badge(1, 1));
    }

    #[test]
    fn an_encrypted_room_that_notifies_nothing_shows_no_badge() {
        // Muted, or on "Mentions and keywords" with no mention: the push rules
        // gave no action, whatever the server counted.
        assert_eq!(select_counts(true, SERVER, client(0, 0)), badge(0, 0));
    }

    #[test]
    fn only_receipts_and_unread_markers_change_the_counts() {
        use RoomInfoNotableUpdateReasons as Reasons;
        assert!(counts_may_have_changed(Reasons::READ_RECEIPT));
        assert!(counts_may_have_changed(
            Reasons::UNREAD_MARKER | Reasons::DISPLAY_NAME
        ));
        assert!(!counts_may_have_changed(Reasons::DISPLAY_NAME));
        assert!(!counts_may_have_changed(Reasons::empty()));
    }

    #[test]
    fn a_mention_always_counts_as_a_notification() {
        assert_eq!(select_counts(true, SERVER, client(0, 2)), badge(2, 2));
        let server = ServerCounts {
            notifications: 0,
            highlights: 3,
        };
        assert_eq!(select_counts(false, server, client(0, 0)), badge(3, 3));
    }
}
