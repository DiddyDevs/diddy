//! What the space rail and the room list show, as plain functions.
//!
//! Kept free of GPUI so the filtering, ordering and badge rules can be tested.

use std::collections::{HashMap, HashSet};

use diddy_core::{
    DeviceVerification, EncryptionStatus, NotificationLevel, RoomSummary, SpaceSummary,
};

use crate::icons::Icon;

use crate::state::Page;

/// The entry selected in the space rail.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum RailSelection {
    /// Rooms outside any space, without direct chats.
    #[default]
    Home,
    DirectMessages,
    Space(String),
    /// Notifications, invites and saved messages; always offered, like the
    /// previous client's Inbox.
    Inbox,
}

/// Unread counters, summed over several rooms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unread {
    pub notifications: u64,
    pub highlights: u64,
}

impl Unread {
    /// What one room contributes to badges. A muted room only counts its
    /// mentions.
    pub fn of(room: &RoomSummary) -> Self {
        let notifications = if room.is_muted() {
            room.unread_highlights
        } else {
            room.unread_notifications
        };
        Self {
            notifications,
            highlights: room.unread_highlights,
        }
    }

    /// The sum over `rooms`, as on an account's badge.
    pub fn of_rooms(rooms: &[RoomSummary]) -> Self {
        let mut unread = Self::default();
        for room in rooms {
            unread.notifications = unread
                .notifications
                .saturating_add(Self::of(room).notifications);
            unread.highlights = unread.highlights.saturating_add(room.unread_highlights);
        }
        unread
    }

    fn add(&mut self, room: &RoomSummary) {
        let room = Self::of(room);
        self.notifications += room.notifications;
        self.highlights += room.highlights;
    }

    pub fn is_empty(&self) -> bool {
        self.notifications == 0 && self.highlights == 0
    }
}

/// One row of the room list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListEntry<'a> {
    /// A collapsible sub-space.
    Header {
        space: &'a SpaceSummary,
        depth: usize,
        collapsed: bool,
        unread: Unread,
    },
    Room {
        room: &'a RoomSummary,
        depth: usize,
    },
}

/// Spaces that are not inside another joined space, in rail order.
pub fn top_level_spaces(spaces: &[SpaceSummary]) -> Vec<&SpaceSummary> {
    let known: HashSet<&str> = spaces.iter().map(|space| space.id.as_str()).collect();
    spaces
        .iter()
        .filter(|space| {
            space
                .parent_ids
                .iter()
                .all(|parent| !known.contains(parent.as_str()))
        })
        .collect()
}

/// A selected space can disappear (left, or logout); then there is nothing
/// to show and the UI falls back to Home.
pub fn is_valid(selection: &RailSelection, spaces: &[SpaceSummary]) -> bool {
    match selection {
        RailSelection::Space(id) => spaces.iter().any(|space| &space.id == id),
        _ => true,
    }
}

/// Rooms that belong to Home: no direct chats, not in any joined space.
fn is_home_room(room: &RoomSummary, known_spaces: &HashSet<&str>) -> bool {
    !room.is_direct
        && !room
            .parent_space_ids
            .iter()
            .any(|parent| known_spaces.contains(parent.as_str()))
}

fn known_spaces(spaces: &[SpaceSummary]) -> HashSet<&str> {
    spaces.iter().map(|space| space.id.as_str()).collect()
}

/// How Home orders its rooms, like the old client: A to Z by title, ignoring
/// case and any "#", so a row does not move when a message arrives. The sort
/// is stable, so rooms with the same title keep their recency order.
fn home_sort_key(room: &RoomSummary) -> String {
    room.title().replace('#', "").to_lowercase()
}

/// Home's "Favourites", A to Z: every joined room tagged `m.favourite`, also
/// one inside a space, but never a direct chat (as in the previous client).
pub fn home_favourites(rooms: &[RoomSummary]) -> Vec<&RoomSummary> {
    let mut favourites: Vec<&RoomSummary> = rooms
        .iter()
        .filter(|room| room.is_favourite && !room.is_direct)
        .collect();
    favourites.sort_by_cached_key(|room| home_sort_key(room));
    favourites
}

/// Whether Home shows its "Rooms" category: when it has rooms that are not
/// favourites, or no favourites to show instead.
pub fn shows_home_rooms(other_rooms: usize, favourites: usize) -> bool {
    other_rooms > 0 || favourites == 0
}

/// The rows to show for `selection`. Home lists its rooms A to Z (see
/// [`home_sort_key`]), favourites aside (see [`home_favourites`]); direct
/// messages keep `rooms`' order (most recent first); inside a space the
/// space's own child order wins.
pub fn room_list<'a>(
    selection: &RailSelection,
    rooms: &'a [RoomSummary],
    spaces: &'a [SpaceSummary],
    collapsed: &HashSet<String>,
) -> Vec<ListEntry<'a>> {
    match selection {
        RailSelection::Home => {
            let known = known_spaces(spaces);
            let mut home: Vec<&RoomSummary> = rooms
                .iter()
                .filter(|room| is_home_room(room, &known) && !room.is_favourite)
                .collect();
            home.sort_by_cached_key(|room| home_sort_key(room));
            home.into_iter()
                .map(|room| ListEntry::Room { room, depth: 0 })
                .collect()
        }
        RailSelection::DirectMessages => rooms
            .iter()
            .filter(|room| room.is_direct)
            .map(|room| ListEntry::Room { room, depth: 0 })
            .collect(),
        // The Inbox lists its pages, not rooms; the sidebar draws them itself.
        RailSelection::Inbox => Vec::new(),
        RailSelection::Space(id) => {
            let spaces_by_id: HashMap<&str, &SpaceSummary> =
                spaces.iter().map(|s| (s.id.as_str(), s)).collect();
            let Some(&root) = spaces_by_id.get(id.as_str()) else {
                return Vec::new();
            };
            let rooms_by_id: HashMap<&str, &RoomSummary> =
                rooms.iter().map(|r| (r.id.as_str(), r)).collect();
            let mut out = Vec::new();
            let mut visited = HashSet::from([root.id.as_str()]);
            push_space(
                root,
                0,
                &rooms_by_id,
                &spaces_by_id,
                collapsed,
                &mut visited,
                &mut out,
            );
            out
        }
    }
}

/// Direct rooms first, then sub-spaces as sections. `visited` guards against
/// cycles even though the core already removes them.
fn push_space<'a>(
    space: &'a SpaceSummary,
    depth: usize,
    rooms: &HashMap<&str, &'a RoomSummary>,
    spaces: &HashMap<&str, &'a SpaceSummary>,
    collapsed: &HashSet<String>,
    visited: &mut HashSet<&'a str>,
    out: &mut Vec<ListEntry<'a>>,
) {
    let children = || space.children.iter().map(String::as_str);
    out.extend(
        children()
            .filter_map(|id| rooms.get(id))
            .filter(|room| !room.is_direct)
            .map(|&room| ListEntry::Room { room, depth }),
    );
    for id in children() {
        let Some(&sub) = spaces.get(id) else { continue };
        if !visited.insert(sub.id.as_str()) {
            continue;
        }
        let is_collapsed = collapsed.contains(&sub.id);
        out.push(ListEntry::Header {
            space: sub,
            depth,
            collapsed: is_collapsed,
            unread: aggregate(sub, rooms, spaces),
        });
        if !is_collapsed {
            push_space(sub, depth + 1, rooms, spaces, collapsed, visited, out);
        }
    }
}

/// The unread counts of every room below `space`.
fn aggregate(
    space: &SpaceSummary,
    rooms: &HashMap<&str, &RoomSummary>,
    spaces: &HashMap<&str, &SpaceSummary>,
) -> Unread {
    let mut unread = Unread::default();
    for room in rooms_below(space, rooms, spaces) {
        unread.add(room);
    }
    unread
}

/// The rooms below `space`, sub-spaces included, each once, without direct
/// chats.
fn rooms_below<'a>(
    space: &SpaceSummary,
    rooms: &HashMap<&str, &'a RoomSummary>,
    spaces: &HashMap<&str, &SpaceSummary>,
) -> Vec<&'a RoomSummary> {
    let mut below = Vec::new();
    let mut seen_rooms = HashSet::new();
    let mut seen_spaces = HashSet::from([space.id.as_str()]);
    let mut pending = vec![space];
    while let Some(space) = pending.pop() {
        for id in space.children.iter().map(String::as_str) {
            if let Some(&room) = rooms.get(id) {
                if !room.is_direct && seen_rooms.insert(id) {
                    below.push(room);
                }
            } else if let Some(&sub) = spaces.get(id)
                && seen_spaces.insert(id)
            {
                pending.push(sub);
            }
        }
    }
    below
}

/// Partners of direct chats whose presence has not been asked for yet, each
/// once: the room list shows it on their avatar, and sliding sync does not
/// deliver presence by itself.
pub fn dm_presence_to_request<'a>(
    rooms: &'a [RoomSummary],
    requested: &HashSet<String>,
) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    rooms
        .iter()
        .filter(|room| room.is_direct)
        .filter_map(|room| room.dm_user_id.as_deref())
        .filter(|user_id| !requested.contains(*user_id) && seen.insert(*user_id))
        .collect()
}

/// The old client's empty states of the room list. Home counts its direct
/// chats too (it lists them as a category there), so it is only empty
/// without any room at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyList {
    /// "No Rooms", with Create Room and Explore Community Rooms.
    Home,
    /// "No Direct Messages", with Direct Message.
    DirectMessages,
}

/// Which empty state the list for `selection` shows, if any. Spaces keep
/// their plain line, and invites are only offered while there are any.
pub fn empty_list(
    selection: &RailSelection,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> Option<EmptyList> {
    match selection {
        RailSelection::Home => {
            let known = known_spaces(spaces);
            let empty = !rooms
                .iter()
                .any(|room| room.is_direct || room.is_favourite || is_home_room(room, &known));
            empty.then_some(EmptyList::Home)
        }
        RailSelection::DirectMessages => {
            (!rooms.iter().any(|room| room.is_direct)).then_some(EmptyList::DirectMessages)
        }
        RailSelection::Space(_) | RailSelection::Inbox => None,
    }
}

/// The rooms whose unread counts make up a rail entry's badge: Home and
/// DMs their own rooms, a space all rooms below it, including sub-spaces.
/// Every room counts once.
pub fn rooms_of<'a>(
    selection: &RailSelection,
    rooms: &'a [RoomSummary],
    spaces: &[SpaceSummary],
) -> Vec<&'a RoomSummary> {
    match selection {
        RailSelection::Home => {
            let known = known_spaces(spaces);
            rooms
                .iter()
                .filter(|room| is_home_room(room, &known))
                .collect()
        }
        RailSelection::DirectMessages => rooms.iter().filter(|room| room.is_direct).collect(),
        RailSelection::Space(id) => {
            let rooms_by_id: HashMap<&str, &RoomSummary> =
                rooms.iter().map(|r| (r.id.as_str(), r)).collect();
            let spaces_by_id: HashMap<&str, &SpaceSummary> =
                spaces.iter().map(|s| (s.id.as_str(), s)).collect();
            spaces_by_id
                .get(id.as_str())
                .map(|space| rooms_below(space, &rooms_by_id, &spaces_by_id))
                .unwrap_or_default()
        }
        RailSelection::Inbox => Vec::new(),
    }
}

/// Badge of a rail entry: the sum over [`rooms_of`].
pub fn unread_for(
    selection: &RailSelection,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> Unread {
    let mut unread = Unread::default();
    for room in rooms_of(selection, rooms, spaces) {
        unread.add(room);
    }
    unread
}

/// Every invite counts like a mention, on the Inbox's "Invites" row only. As
/// in Cinny, invites are not part of the unread total in the title and tray.
pub fn invite_badge(invites: usize) -> Unread {
    Unread {
        notifications: invites as u64,
        highlights: invites as u64,
    }
}

/// The rows of the Inbox list, in the previous client's order
/// (`app/pages/client/inbox/Inbox.tsx`).
pub const INBOX_PAGES: [Page; 3] = [Page::Notifications, Page::Invites, Page::Saved];

/// Whether `page` is one of the Inbox's.
pub fn is_inbox_page(page: &Page) -> bool {
    INBOX_PAGES.contains(page)
}

/// Label of an Inbox row, also the title of its page.
pub fn inbox_page_title(page: &Page) -> Option<&'static str> {
    match page {
        Page::Notifications => Some("Notifications"),
        Page::Invites => Some("Invites"),
        Page::Saved => Some("Saved"),
        _ => None,
    }
}

/// What the Inbox tile opens: the Inbox page shown last, as the previous
/// client remembers it; the first time, Invites while there are any and
/// Notifications otherwise.
pub fn inbox_page_to_open(last: Option<&Page>, invites: usize) -> Page {
    match last {
        Some(page) if is_inbox_page(page) => page.clone(),
        _ if invites > 0 => Page::Invites,
        _ => Page::Notifications,
    }
}

/// The badge of the Inbox tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxBadge {
    None,
    /// The number of invites, in the mention colour.
    Invites(usize),
    /// No invites, but a mention is unread somewhere.
    MentionDot,
}

/// The Inbox badge of the previous client: the invite count, or without
/// invites a dot for an unread mention in any room, muted ones included.
pub fn inbox_badge(invites: usize, rooms: &[RoomSummary]) -> InboxBadge {
    if invites > 0 {
        InboxBadge::Invites(invites)
    } else if rooms.iter().any(|room| room.unread_highlights > 0) {
        InboxBadge::MentionDot
    } else {
        InboxBadge::None
    }
}

/// Whether the list of `selection` has `room`, folded sections included.
fn lists_room(selection: &RailSelection, room: &RoomSummary, spaces: &[SpaceSummary]) -> bool {
    room_list(
        selection,
        std::slice::from_ref(room),
        spaces,
        &HashSet::new(),
    )
    .iter()
    .any(|entry| matches!(entry, ListEntry::Room { .. }))
}

/// The rail entry whose list has `room`, staying on the current one if it does.
pub fn selection_showing(
    room: &RoomSummary,
    current: &RailSelection,
    spaces: &[SpaceSummary],
) -> RailSelection {
    let shows = |selection: &RailSelection| lists_room(selection, room, spaces);
    if shows(current) {
        return current.clone();
    }
    if room.is_direct {
        return RailSelection::DirectMessages;
    }
    top_level_spaces(spaces)
        .into_iter()
        .map(|space| RailSelection::Space(space.id.clone()))
        .find(shows)
        .unwrap_or(RailSelection::Home)
}

/// What a rail entry showed when the user left it, to show again when they
/// come back, as the previous client does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailView {
    /// No room open: the welcome page.
    Welcome,
    Room(String),
    /// A space's lobby (its ID).
    Lobby(String),
}

/// What opening `selection` from the rail shows: the room or lobby it showed
/// last, as long as it is still there. Otherwise, as on the first visit, a
/// space opens its lobby and Home and direct messages the welcome page.
pub fn view_to_restore(
    selection: &RailSelection,
    remembered: Option<&RailView>,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> RailView {
    let still_there = match remembered {
        Some(RailView::Welcome) => true,
        Some(RailView::Room(id)) => rooms
            .iter()
            .find(|room| &room.id == id)
            .is_some_and(|room| lists_room(selection, room, spaces)),
        Some(RailView::Lobby(id)) => spaces.iter().any(|space| &space.id == id),
        None => false,
    };
    match (remembered, selection) {
        (Some(view), _) if still_there => view.clone(),
        (_, RailSelection::Space(id)) => RailView::Lobby(id.clone()),
        _ => RailView::Welcome,
    }
}

/// Name of the selected entry for the sidebar title.
pub fn title<'a>(selection: &RailSelection, spaces: &'a [SpaceSummary]) -> &'a str {
    match selection {
        RailSelection::Home => "Home",
        RailSelection::DirectMessages => "Direct messages",
        RailSelection::Inbox => "Inbox",
        RailSelection::Space(id) => spaces
            .iter()
            .find(|space| &space.id == id)
            .map_or("Space", |space| space.name.as_str()),
    }
}

/// Whether `input` looks like `@localpart:server`, enough to avoid a round
/// trip for obvious typos. The homeserver has the final say.
pub fn looks_like_user_id(input: &str) -> bool {
    let Some(rest) = input.trim().strip_prefix('@') else {
        return false;
    };
    match rest.split_once(':') {
        Some((local, server)) => {
            !local.is_empty() && !server.is_empty() && !input.trim().contains(char::is_whitespace)
        }
        None => false,
    }
}

/// The icon at the start of a room row, from its type and join rule, like
/// the previous client's `getRoomIconSrc`: a speaker for call rooms, a hash
/// otherwise, each with a globe when anyone can join.
pub fn room_icon(room: &RoomSummary) -> Icon {
    match (room.is_call_room, room.is_public) {
        (true, true) => Icon::VolumeHighGlobe,
        (true, false) => Icon::VolumeHigh,
        (false, true) => Icon::HashGlobe,
        (false, false) => Icon::Hash,
    }
}

/// The bell after a room's name when its notification setting is not the
/// account default (the previous client's `getRoomNotificationModeIcon`).
pub fn notification_bell(level: NotificationLevel) -> Option<Icon> {
    match level {
        NotificationLevel::Default => None,
        NotificationLevel::AllMessages => Some(Icon::BellRing),
        NotificationLevel::MentionsOnly => Some(Icon::BellPing),
        NotificationLevel::Mute => Some(Icon::BellMute),
    }
}

/// Whether a room row shows the typing badge: like the previous client,
/// only on a row that is neither open nor unread, which show more important
/// things there.
pub fn shows_typing(typing: bool, active: bool, unread: Unread) -> bool {
    typing && !active && unread.notifications == 0
}

/// The shield at the bottom of the rail, as in the previous client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnverifiedShield {
    /// Red: this session is not verified.
    ThisDevice,
    /// Amber, with a count: other sessions of the account are not verified.
    OtherDevices(usize),
}

impl UnverifiedShield {
    pub fn tooltip(self) -> &'static str {
        match self {
            Self::ThisDevice => "Unverified Device",
            Self::OtherDevices(_) => "Unverified Devices",
        }
    }
}

/// Which shield the rail shows, if any. Only once the account uses
/// cross-signing, like the old client; this session's own state wins over
/// the count of other unverified sessions.
pub fn unverified_shield(
    status: &EncryptionStatus,
    other_unverified: usize,
) -> Option<UnverifiedShield> {
    if !status.has_identity {
        None
    } else if status.device == DeviceVerification::Unverified {
        Some(UnverifiedShield::ThisDevice)
    } else {
        (other_unverified > 0).then_some(UnverifiedShield::OtherDevices(other_unverified))
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::EncryptionStatus;

    #[test]
    fn shield_warns_about_this_session_first() {
        let status = |has_identity, device| EncryptionStatus {
            has_identity,
            device,
            ..EncryptionStatus::default()
        };
        let verified = status(true, DeviceVerification::Verified);
        let unverified = status(true, DeviceVerification::Unverified);
        assert_eq!(unverified_shield(&verified, 0), None);
        assert_eq!(
            unverified_shield(&verified, 2),
            Some(UnverifiedShield::OtherDevices(2))
        );
        assert_eq!(
            unverified_shield(&unverified, 2),
            Some(UnverifiedShield::ThisDevice)
        );
        // Still loading, or no cross-signing yet: nothing to warn about.
        assert_eq!(
            unverified_shield(&status(true, DeviceVerification::Unknown), 0),
            None
        );
        assert_eq!(
            unverified_shield(&status(false, DeviceVerification::Unverified), 3),
            None
        );
        assert_eq!(UnverifiedShield::ThisDevice.tooltip(), "Unverified Device");
        assert_eq!(
            UnverifiedShield::OtherDevices(1).tooltip(),
            "Unverified Devices"
        );
    }

    #[test]
    fn the_typing_badge_only_shows_on_quiet_rows() {
        let quiet = Unread::default();
        let unread = Unread {
            notifications: 2,
            highlights: 0,
        };
        assert!(shows_typing(true, false, quiet));
        assert!(!shows_typing(false, false, quiet));
        assert!(!shows_typing(true, true, quiet));
        assert!(!shows_typing(true, false, unread));
    }

    use super::*;
    use diddy_core::NotificationLevel;

    #[test]
    fn room_icons_follow_type_and_join_rule() {
        let mut room = RoomSummary::default();
        assert_eq!(room_icon(&room), Icon::Hash);
        room.is_public = true;
        assert_eq!(room_icon(&room), Icon::HashGlobe);
        room.is_call_room = true;
        assert_eq!(room_icon(&room), Icon::VolumeHighGlobe);
        room.is_public = false;
        assert_eq!(room_icon(&room), Icon::VolumeHigh);
    }

    #[test]
    fn only_a_room_setting_shows_a_bell() {
        assert_eq!(notification_bell(NotificationLevel::Default), None);
        assert_eq!(
            notification_bell(NotificationLevel::AllMessages),
            Some(Icon::BellRing)
        );
        assert_eq!(
            notification_bell(NotificationLevel::MentionsOnly),
            Some(Icon::BellPing)
        );
        assert_eq!(
            notification_bell(NotificationLevel::Mute),
            Some(Icon::BellMute)
        );
    }

    fn room(id: &str, parents: &[&str], direct: bool, unread: (u64, u64)) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: id.trim_start_matches('!').into(),
            is_direct: direct,
            unread_notifications: unread.0,
            unread_highlights: unread.1,
            recency: None,
            parent_space_ids: parents.iter().map(|p| p.to_string()).collect(),
            dm_user_id: None,
            dm_display_name: None,
            ..Default::default()
        }
    }

    fn space(id: &str, parents: &[&str], children: &[&str]) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            avatar_url: None,
            name: id.trim_start_matches('!').into(),
            parent_ids: parents.iter().map(|p| p.to_string()).collect(),
            children: children.iter().map(|c| c.to_string()).collect(),
        }
    }

    fn ids(entries: &[ListEntry<'_>]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                ListEntry::Room { room, depth } => format!("{depth}:{}", room.id),
                ListEntry::Header {
                    space,
                    depth,
                    collapsed,
                    ..
                } => format!("{depth}:{}{}", space.id, if *collapsed { "+" } else { "-" }),
            })
            .collect()
    }

    /// !top { !b, !a, !sub { !c } }, plus !loose, a DM and a DM inside !top.
    fn fixture() -> (Vec<RoomSummary>, Vec<SpaceSummary>) {
        let rooms = vec![
            room("!loose", &[], false, (1, 0)),
            room("!dm", &[], true, (4, 1)),
            room("!a", &["!top"], false, (2, 0)),
            room("!b", &["!top"], false, (0, 0)),
            room("!c", &["!sub"], false, (3, 2)),
            room("!dm-in-space", &["!top"], true, (7, 0)),
        ];
        let spaces = vec![
            space("!sub", &["!top"], &["!c"]),
            space(
                "!top",
                &[],
                &["!b", "!sub", "!a", "!dm-in-space", "!not-joined"],
            ),
        ];
        (rooms, spaces)
    }

    #[test]
    fn asks_once_for_each_dm_partners_presence() {
        let mut rooms = vec![
            room("!dm1", &[], true, (0, 0)),
            room("!dm2", &[], true, (0, 0)),
            room("!dm3", &[], true, (0, 0)),
            room("!group", &[], false, (0, 0)),
            room("!dm4", &[], true, (0, 0)),
        ];
        rooms[0].dm_user_id = Some("@a:x".into());
        rooms[1].dm_user_id = Some("@b:x".into());
        // A second chat with the same person.
        rooms[2].dm_user_id = Some("@a:x".into());
        rooms[3].dm_user_id = Some("@c:x".into());
        // No partner known (everyone left).
        rooms[4].dm_user_id = None;
        assert_eq!(
            dm_presence_to_request(&rooms, &HashSet::new()),
            ["@a:x", "@b:x"]
        );
        let requested = HashSet::from(["@a:x".to_owned()]);
        assert_eq!(dm_presence_to_request(&rooms, &requested), ["@b:x"]);
    }

    #[test]
    fn empty_states_follow_the_old_client() {
        let (rooms, spaces) = fixture();
        // Rooms exist: no empty state anywhere.
        assert_eq!(empty_list(&RailSelection::Home, &rooms, &spaces), None);
        assert_eq!(
            empty_list(&RailSelection::DirectMessages, &rooms, &spaces),
            None
        );
        // Only rooms inside spaces: Home is empty, unless there are DMs.
        let in_spaces: Vec<_> = rooms
            .iter()
            .filter(|room| !room.parent_space_ids.is_empty())
            .cloned()
            .collect();
        assert_eq!(empty_list(&RailSelection::Home, &in_spaces, &spaces), None);
        let no_dms: Vec<_> = in_spaces
            .into_iter()
            .filter(|room| !room.is_direct)
            .collect();
        assert_eq!(
            empty_list(&RailSelection::Home, &no_dms, &spaces),
            Some(EmptyList::Home)
        );
        assert_eq!(
            empty_list(&RailSelection::DirectMessages, &no_dms, &spaces),
            Some(EmptyList::DirectMessages)
        );
        // A space keeps its own line; invites are hidden when there are none.
        let space = RailSelection::Space("!top".into());
        assert_eq!(empty_list(&space, &[], &spaces), None);
        assert_eq!(empty_list(&RailSelection::Inbox, &[], &[]), None);
    }

    #[test]
    fn rail_entries_reopen_what_they_showed() {
        let (rooms, spaces) = fixture();
        let top = RailSelection::Space("!top".into());
        let restore = |selection: &RailSelection, view: Option<RailView>| {
            view_to_restore(selection, view.as_ref(), &rooms, &spaces)
        };
        // First visit: a space opens its lobby, Home the welcome page.
        assert_eq!(restore(&top, None), RailView::Lobby("!top".into()));
        assert_eq!(restore(&RailSelection::Home, None), RailView::Welcome);
        assert_eq!(
            restore(&RailSelection::DirectMessages, None),
            RailView::Welcome
        );
        // The room it showed last, also inside a sub-space.
        assert_eq!(
            restore(&top, Some(RailView::Room("!c".into()))),
            RailView::Room("!c".into())
        );
        assert_eq!(
            restore(&RailSelection::Home, Some(RailView::Room("!loose".into()))),
            RailView::Room("!loose".into())
        );
        assert_eq!(
            restore(&top, Some(RailView::Lobby("!sub".into()))),
            RailView::Lobby("!sub".into())
        );
        assert_eq!(restore(&top, Some(RailView::Welcome)), RailView::Welcome);
        // Left since, or no longer listed there: as on the first visit.
        assert_eq!(
            restore(&RailSelection::Home, Some(RailView::Room("!gone".into()))),
            RailView::Welcome
        );
        assert_eq!(
            restore(&RailSelection::Home, Some(RailView::Room("!a".into()))),
            RailView::Welcome
        );
        assert_eq!(
            restore(&top, Some(RailView::Lobby("!gone".into()))),
            RailView::Lobby("!top".into())
        );
    }

    #[test]
    fn home_shows_orphans_without_dms() {
        let (rooms, spaces) = fixture();
        let list = room_list(&RailSelection::Home, &rooms, &spaces, &HashSet::new());
        assert_eq!(ids(&list), ["0:!loose"]);
    }

    #[test]
    fn home_sorts_a_to_z_ignoring_case_and_hashes() {
        let mut rooms = vec![
            room("!z", &[], false, (0, 0)),
            room("!b", &[], false, (0, 0)),
            room("!hash", &[], false, (0, 0)),
            room("!upper", &[], false, (0, 0)),
            room("!dm", &[], true, (0, 0)),
            room("!b2", &[], false, (0, 0)),
        ];
        rooms[0].name = "zebra".into();
        rooms[1].name = "beta".into();
        rooms[2].name = "#alpha".into();
        rooms[3].name = "Gamma".into();
        rooms[4].name = "aaa direct".into();
        // Same title as "beta": keeps its place after it (recency order).
        rooms[5].name = "Beta".into();
        let list = room_list(&RailSelection::Home, &rooms, &[], &HashSet::new());
        assert_eq!(ids(&list), ["0:!hash", "0:!b", "0:!b2", "0:!upper", "0:!z"]);
    }

    #[test]
    fn favourites_leave_rooms_and_skip_direct_chats() {
        let (mut rooms, spaces) = fixture();
        for room in &mut rooms {
            // A Home room, a room inside a space and a direct chat.
            room.is_favourite = matches!(room.id.as_str(), "!loose" | "!c" | "!dm");
        }
        rooms[0].name = "Zoo".into();
        let favourites: Vec<_> = home_favourites(&rooms)
            .iter()
            .map(|room| room.id.as_str())
            .collect();
        assert_eq!(favourites, ["!c", "!loose"]);
        // Home's "Rooms" no longer lists the favourite, and with nothing left
        // the category gives way to "Favourites".
        let list = room_list(&RailSelection::Home, &rooms, &spaces, &HashSet::new());
        assert!(ids(&list).is_empty());
        assert!(!shows_home_rooms(list.len(), favourites.len()));
        assert!(shows_home_rooms(0, 0));
        assert!(shows_home_rooms(2, 1));
        // A favourite inside a space keeps Home from looking empty.
        let only_c: Vec<_> = rooms
            .iter()
            .filter(|room| room.id == "!c")
            .cloned()
            .collect();
        assert_eq!(empty_list(&RailSelection::Home, &only_c, &spaces), None);
    }

    #[test]
    fn room_whose_parent_is_gone_falls_back_to_home() {
        let (rooms, _) = fixture();
        let list = room_list(&RailSelection::Home, &rooms, &[], &HashSet::new());
        assert_eq!(ids(&list), ["0:!a", "0:!b", "0:!c", "0:!loose"]);
    }

    #[test]
    fn dms_list_only_direct_chats_in_given_order() {
        let (rooms, spaces) = fixture();
        let list = room_list(
            &RailSelection::DirectMessages,
            &rooms,
            &spaces,
            &HashSet::new(),
        );
        assert_eq!(ids(&list), ["0:!dm", "0:!dm-in-space"]);
    }

    #[test]
    fn space_lists_rooms_in_child_order_then_sub_spaces() {
        let (rooms, spaces) = fixture();
        let list = room_list(
            &RailSelection::Space("!top".into()),
            &rooms,
            &spaces,
            &HashSet::new(),
        );
        assert_eq!(ids(&list), ["0:!b", "0:!a", "0:!sub-", "1:!c"]);
    }

    #[test]
    fn collapsed_sub_space_hides_its_rooms_but_keeps_its_badge() {
        let (rooms, spaces) = fixture();
        let collapsed = HashSet::from(["!sub".to_string()]);
        let list = room_list(
            &RailSelection::Space("!top".into()),
            &rooms,
            &spaces,
            &collapsed,
        );
        assert_eq!(ids(&list), ["0:!b", "0:!a", "0:!sub+"]);
        let ListEntry::Header { unread, .. } = &list[2] else {
            panic!("expected a header");
        };
        assert_eq!(
            *unread,
            Unread {
                notifications: 3,
                highlights: 2
            }
        );
    }

    #[test]
    fn unknown_space_is_empty() {
        let (rooms, spaces) = fixture();
        let selection = RailSelection::Space("!gone".into());
        assert!(room_list(&selection, &rooms, &spaces, &HashSet::new()).is_empty());
        assert!(!is_valid(&selection, &spaces));
        assert!(is_valid(&RailSelection::Home, &[]));
    }

    #[test]
    fn cyclic_input_terminates() {
        let rooms = vec![room("!r", &["!x"], false, (1, 0))];
        let spaces = vec![
            space("!x", &["!y"], &["!y", "!r"]),
            space("!y", &["!x"], &["!x"]),
        ];
        let selection = RailSelection::Space("!x".into());
        let list = room_list(&selection, &rooms, &spaces, &HashSet::new());
        assert_eq!(ids(&list), ["0:!r", "0:!y-"]);
        assert_eq!(unread_for(&selection, &rooms, &spaces).notifications, 1);
        assert!(top_level_spaces(&spaces).is_empty());
    }

    #[test]
    fn rail_shows_top_level_spaces_only() {
        let (_, spaces) = fixture();
        let top: Vec<_> = top_level_spaces(&spaces)
            .iter()
            .map(|s| &s.id[..])
            .collect();
        assert_eq!(top, ["!top"]);
    }

    #[test]
    fn badges_aggregate_per_rail_entry() {
        let (rooms, spaces) = fixture();
        let unread = |selection| unread_for(&selection, &rooms, &spaces);
        // Home: only !loose.
        assert_eq!(
            unread(RailSelection::Home),
            Unread {
                notifications: 1,
                highlights: 0
            }
        );
        // DMs: both, wherever they are listed.
        assert_eq!(
            unread(RailSelection::DirectMessages),
            Unread {
                notifications: 11,
                highlights: 1
            }
        );
        // !top: !a + !b + (!sub: !c); the DM inside the space does not count.
        assert_eq!(
            unread(RailSelection::Space("!top".into())),
            Unread {
                notifications: 5,
                highlights: 2
            }
        );
        assert!(unread(RailSelection::Space("!gone".into())).is_empty());
    }

    #[test]
    fn muted_rooms_only_count_mentions() {
        let muted = |id, unread| RoomSummary {
            notification_level: NotificationLevel::Mute,
            ..room(id, &[], false, unread)
        };
        let rooms = vec![
            muted("!quiet", (5, 0)),
            muted("!mentioned", (4, 1)),
            room("!loud", &[], false, (2, 0)),
        ];
        assert!(Unread::of(&rooms[0]).is_empty());
        assert_eq!(
            unread_for(&RailSelection::Home, &rooms, &[]),
            Unread {
                notifications: 3,
                highlights: 1
            }
        );
    }

    #[test]
    fn other_levels_keep_the_full_count() {
        for level in NotificationLevel::ALL {
            if level == NotificationLevel::Mute {
                continue;
            }
            let room = RoomSummary {
                notification_level: level,
                ..room("!r", &[], false, (3, 1))
            };
            assert_eq!(Unread::of(&room).notifications, 3, "{level:?}");
        }
    }

    #[test]
    fn room_in_two_sub_spaces_counts_once() {
        let rooms = vec![room("!r", &["!a", "!b"], false, (2, 1))];
        let spaces = vec![
            space("!top", &[], &["!a", "!b"]),
            space("!a", &["!top"], &["!r"]),
            space("!b", &["!top"], &["!r"]),
        ];
        let unread = unread_for(&RailSelection::Space("!top".into()), &rooms, &spaces);
        assert_eq!(unread.notifications, 2);
    }

    #[test]
    fn inbox_lists_no_rooms_and_invites_count_as_mentions() {
        let (rooms, spaces) = fixture();
        let list = room_list(&RailSelection::Inbox, &rooms, &spaces, &HashSet::new());
        assert!(list.is_empty());
        assert!(unread_for(&RailSelection::Inbox, &rooms, &spaces).is_empty());
        assert_eq!(
            invite_badge(2),
            Unread {
                notifications: 2,
                highlights: 2
            }
        );
        assert!(invite_badge(0).is_empty());
    }

    #[test]
    fn inbox_rows_keep_the_previous_order_and_wording() {
        let titles: Vec<_> = INBOX_PAGES
            .iter()
            .map(|page| inbox_page_title(page).unwrap())
            .collect();
        assert_eq!(titles, ["Notifications", "Invites", "Saved"]);
        assert!(INBOX_PAGES.iter().all(is_inbox_page));
        assert!(!is_inbox_page(&Page::Explore));
        assert!(!is_inbox_page(&Page::Lobby("!s".into())));
        assert_eq!(inbox_page_title(&Page::Explore), None);
    }

    #[test]
    fn inbox_opens_invites_while_there_are_any() {
        assert_eq!(inbox_page_to_open(None, 0), Page::Notifications);
        assert_eq!(inbox_page_to_open(None, 3), Page::Invites);
        // The page shown last wins, invites or not.
        assert_eq!(inbox_page_to_open(Some(&Page::Saved), 3), Page::Saved);
        assert_eq!(
            inbox_page_to_open(Some(&Page::Notifications), 1),
            Page::Notifications
        );
        assert_eq!(inbox_page_to_open(Some(&Page::Invites), 0), Page::Invites);
        // A page outside the Inbox is not remembered for it.
        assert_eq!(inbox_page_to_open(Some(&Page::Explore), 2), Page::Invites);
    }

    #[test]
    fn inbox_badge_counts_invites_else_marks_a_mention() {
        let rooms = vec![
            room("!quiet", &[], false, (4, 0)),
            room("!mention", &["!top"], false, (2, 1)),
        ];
        assert_eq!(inbox_badge(2, &rooms), InboxBadge::Invites(2));
        assert_eq!(inbox_badge(0, &rooms), InboxBadge::MentionDot);
        // Plain unread messages are no news for the Inbox.
        assert_eq!(inbox_badge(0, &rooms[..1]), InboxBadge::None);
        assert_eq!(inbox_badge(0, &[]), InboxBadge::None);
        // A muted room's mention still counts.
        let muted = RoomSummary {
            notification_level: NotificationLevel::Mute,
            ..room("!muted", &[], true, (1, 1))
        };
        assert_eq!(inbox_badge(0, &[muted]), InboxBadge::MentionDot);
    }

    #[test]
    fn opening_a_room_picks_the_list_that_has_it() {
        let (rooms, spaces) = fixture();
        let find = |id: &str| rooms.iter().find(|room| room.id == id).unwrap();
        let showing = |id, current| selection_showing(find(id), &current, &spaces);
        let top = RailSelection::Space("!top".into());
        assert_eq!(showing("!loose", top.clone()), RailSelection::Home);
        // Nested in a sub-space: the top-level space shows it.
        assert_eq!(showing("!c", RailSelection::Home), top);
        // Already visible in the sub-space that is selected.
        let sub = RailSelection::Space("!sub".into());
        assert_eq!(showing("!c", sub.clone()), sub);
        assert_eq!(
            showing("!dm", RailSelection::Inbox),
            RailSelection::DirectMessages
        );
    }

    #[test]
    fn titles() {
        let (_, spaces) = fixture();
        assert_eq!(title(&RailSelection::Home, &spaces), "Home");
        assert_eq!(
            title(&RailSelection::DirectMessages, &spaces),
            "Direct messages"
        );
        assert_eq!(title(&RailSelection::Space("!top".into()), &spaces), "top");
        assert_eq!(title(&RailSelection::Space("!x".into()), &spaces), "Space");
    }

    #[test]
    fn user_id_shape() {
        assert!(looks_like_user_id("@alice:example.org"));
        assert!(looks_like_user_id("  @alice:example.org "));
        assert!(!looks_like_user_id("alice:example.org"));
        assert!(!looks_like_user_id("@alice"));
        assert!(!looks_like_user_id("@:example.org"));
        assert!(!looks_like_user_id("@alice:"));
        assert!(!looks_like_user_id("@al ice:example.org"));
    }
}
