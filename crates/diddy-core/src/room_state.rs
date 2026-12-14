//! Reads rooms and spaces from the local store into plain data.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use matrix_sdk::deserialized_responses::SyncOrStrippedState;
use matrix_sdk::ruma::events::{SyncStateEvent, space::child::SpaceChildEventContent};
use matrix_sdk::ruma::{OwnedRoomId, RoomId, UserId};
use matrix_sdk::store::StateStoreExt as _;
use matrix_sdk::{Client, Room, RoomState as Membership};
use matrix_sdk_base::RoomInfoNotableUpdateReasons;
use tracing::trace;

use crate::direct;
use crate::events::{CoreEvent, RoomSummary, SpaceSummary};
use crate::membership::{InviteKind, InviteSummary, LeftRoomSummary};
use crate::profile;
use crate::spaces::{self, RawChild, RawSpace};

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

/// `show_options_rooms` keeps the rooms that only carry profile data.
pub(crate) async fn load(
    client: &Client,
    show_options_rooms: bool,
    stale: &StaleServerCounts,
) -> RoomState {
    let mut raw_spaces = Vec::new();
    let mut rooms = Vec::new();
    for room in client.joined_rooms() {
        let name = room_name(&room).await;
        if room.is_space() {
            raw_spaces.push(RawSpace {
                id: room.room_id().to_string(),
                name,
                avatar_url: room.avatar_url().map(|url| url.to_string()),
                topic: room.topic().filter(|topic| !topic.trim().is_empty()),
                children: space_children(&room).await,
            });
            continue;
        }
        if !show_options_rooms
            && profile::is_options_room(room.name().as_deref(), room.topic().as_deref())
        {
            continue;
        }
        let counts = select_counts(
            room.encryption_state().is_encrypted(),
            stale.in_force(room.room_id(), server_counts(&room)),
            client_counts(&room),
        );
        let is_direct = direct::is_direct_chat(
            room.is_direct().await.unwrap_or(false),
            room.active_members_count(),
        );
        // A group room left in `m.direct` keeps its own name and avatar.
        let (dm_user_id, dm_display_name) = if is_direct {
            dm_partner(&room).await
        } else {
            (None, None)
        };
        rooms.push(RoomSummary {
            id: room.room_id().to_string(),
            name,
            is_direct,
            unread_notifications: counts.notifications,
            unread_highlights: counts.highlights,
            recency: room.recency_stamp().map(u64::from),
            parent_space_ids: Vec::new(),
            dm_user_id,
            dm_display_name,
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
        });
    }

    let room_ids: HashSet<String> = rooms.iter().map(|room| room.id.clone()).collect();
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
        invites: invites(client).await,
        left_rooms: left_rooms(client).await,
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
        if server_counts_are_stale(server, known) {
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

/// Counts from the server stay out of date as long as they are the ones that
/// were out of date: any other counts are newer, sent after something changed.
pub(crate) fn server_counts_are_stale(server: ServerCounts, stale: ServerCounts) -> bool {
    server == stale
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Most recent first.
async fn invites(client: &Client) -> Vec<InviteSummary> {
    let mut rooms = client.invited_rooms();
    rooms.sort_by_key(|room| std::cmp::Reverse(room.recency_stamp().map(u64::from)));
    let mut invites = Vec::with_capacity(rooms.len());
    for room in rooms {
        invites.push(invite_summary(&room).await);
    }
    invites
}

async fn invite_summary(room: &Room) -> InviteSummary {
    let details = room.invite_details().await.ok();
    let inviter = details
        .as_ref()
        .and_then(|details| details.inviter.as_ref());
    let kind = if room.is_space() {
        InviteKind::Space
    } else if room.is_direct().await.unwrap_or(false) {
        InviteKind::DirectMessage
    } else {
        InviteKind::Room
    };
    let mut avatar_url = room.avatar_url().map(|url| url.to_string());
    if avatar_url.is_none() && kind == InviteKind::DirectMessage {
        avatar_url = inviter
            .and_then(|inviter| inviter.avatar_url())
            .map(|url| url.to_string());
    }
    InviteSummary {
        room_id: room.room_id().to_string(),
        name: room_name(room).await,
        avatar_url,
        kind,
        inviter_id: details
            .as_ref()
            .map(|details| details.inviter_id.to_string()),
        inviter_name: inviter
            .and_then(|inviter| inviter.display_name())
            .map(str::to_owned),
    }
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
    match room.cached_display_name() {
        Some(name) => name.to_string(),
        None => match room.display_name().await {
            Ok(name) => name.to_string(),
            Err(_) => room.room_id().to_string(),
        },
    }
}

pub(crate) async fn space_children(space: &Room) -> Vec<RawChild> {
    let Ok(events) = space
        .get_state_events_static::<SpaceChildEventContent>()
        .await
    else {
        return Vec::new();
    };
    events
        .into_iter()
        .filter_map(|event| match event.deserialize() {
            // An empty `via` is how a child gets removed.
            Ok(SyncOrStrippedState::Sync(SyncStateEvent::Original(e)))
                if !e.content.via.is_empty() =>
            {
                Some(RawChild {
                    id: e.state_key.to_string(),
                    order: e.content.order.as_ref().map(|o| o.as_str().to_owned()),
                    sent: u64::from(e.origin_server_ts.0),
                })
            }
            Ok(_) => None,
            Err(err) => {
                trace!(room_id = %space.room_id(), "skipping malformed m.space.child: {err}");
                None
            }
        })
        .collect()
}

/// The single other person of a direct chat, if there is exactly one.
async fn dm_partner(room: &Room) -> (Option<String>, Option<String>) {
    let targets = room.direct_targets();
    let mut users = targets.iter().filter_map(|target| target.as_user_id());
    let (Some(user), None) = (users.next(), users.next()) else {
        return (None, None);
    };
    let display_name = member_display_name(room, user).await;
    (Some(user.to_string()), display_name)
}

/// Read just the two records behind RoomMember::display_name. In particular,
/// rebuilding the room list need not read power levels, ambiguity maps and
/// ignored users for every DM. Require the membership event as the SDK does.
pub(crate) async fn member_display_name(room: &Room, user: &UserId) -> Option<String> {
    let client = room.client();
    let store = client.state_store();
    let (event, profile) = futures_util::future::try_join(
        store.get_member_event(room.room_id(), user),
        store.get_profile(room.room_id(), user),
    )
    .await
    .ok()?;
    let event = event?.deserialize().ok()?;
    // A profile with a cleared name must not revive the old event name.
    match profile {
        Some(profile) => profile.content.displayname,
        None => event.displayname_value().map(str::to_owned),
    }
}

/// The room type of rooms made for calls (MSC3417), from `m.room.create`.
pub(crate) const CALL_ROOM_TYPE: &str = "org.matrix.msc3417.call";

pub(crate) fn is_call_room_type(room_type: Option<&str>) -> bool {
    room_type == Some(CALL_ROOM_TYPE)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_msc3417_type_makes_a_call_room() {
        assert!(super::is_call_room_type(Some("org.matrix.msc3417.call")));
        assert!(!super::is_call_room_type(Some("m.space")));
        assert!(!super::is_call_room_type(Some("io.element.video")));
        assert!(!super::is_call_room_type(None));
    }

    use super::*;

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
