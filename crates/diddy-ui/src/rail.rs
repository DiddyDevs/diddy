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
    #[default]
    Home,
    Space(String),
    /// Notifications, invites and saved messages. The rail has no tile for
    /// it: an invite's notification or toast opens it on the Invites page.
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
        rooms.iter().map(Self::of).sum()
    }

    pub fn of_listed(rooms: &[&RoomSummary]) -> Self {
        rooms.iter().copied().map(Self::of).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.notifications == 0 && self.highlights == 0
    }

    /// The number on a badge. A mention can count without a notification.
    pub fn count(&self) -> u64 {
        self.notifications.max(self.highlights)
    }
}

impl std::iter::Sum for Unread {
    fn sum<I: Iterator<Item = Self>>(all: I) -> Self {
        all.fold(Self::default(), |sum, unread| Self {
            notifications: sum.notifications.saturating_add(unread.notifications),
            highlights: sum.highlights.saturating_add(unread.highlights),
        })
    }
}

/// One row of the room list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListEntry<'a> {
    /// A space's own rooms or a sub-space, as a foldable category (see
    /// [`category_title`]).
    Header {
        space: &'a SpaceSummary,
        /// Its ID for [`is_folded`] and the settings.
        category: String,
        collapsed: bool,
    },
    Room {
        room: &'a RoomSummary,
    },
}

pub const HOME_ROOMS: &str = "home|room";
/// Home's "Favourites" category.
pub const HOME_FAVOURITES: &str = "home|favourite";
/// Home's "Direct Messages" category.
pub const HOME_DIRECT: &str = "home|direct";
/// Home's "Favourites" above "Direct Messages": the favourite direct chats.
pub const HOME_DIRECT_FAVOURITES: &str = "home|direct-favourite";
/// The rooms the user left, at the end of Home. Folded until opened.
pub const HOME_LEFT_ROOMS: &str = "home|left";

pub fn space_category(root: &str, sub_space: &str) -> String {
    format!("{root}|{sub_space}")
}

/// Whether `page` is the lobby of a space that was joined `before` and is
/// not any more.
pub fn left_lobby(page: Option<&Page>, before: &[SpaceSummary], now: &[SpaceSummary]) -> bool {
    let Some(Page::Lobby(id)) = page else {
        return false;
    };
    let listed = |spaces: &[SpaceSummary]| spaces.iter().any(|space| &space.id == id);
    listed(before) && !listed(now)
}

/// Whether `category` is folded, given the categories the user toggled.
/// Most start open; the left rooms start folded, so for them a stored entry
/// means open.
pub fn is_folded(toggled: &HashSet<String>, category: &str) -> bool {
    toggled.contains(category) != (category == HOME_LEFT_ROOMS)
}

/// Rooms that stay listed when their category is folded, like the previous
/// client: unread ones, the open one and, inside a space, the room of the
/// call the user is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kept<'a> {
    pub selected: Option<&'a str>,
    pub call: Option<&'a str>,
}

impl Kept<'_> {
    fn keeps(&self, room: &RoomSummary) -> bool {
        Unread::of(room).notifications > 0
            || self.selected == Some(room.id.as_str())
            || self.call == Some(room.id.as_str())
    }
}

fn category_rooms<'a>(
    mut rooms: Vec<&'a RoomSummary>,
    folded: bool,
    kept: Kept<'_>,
    order: impl FnOnce(&mut Vec<&'a RoomSummary>),
) -> Vec<&'a RoomSummary> {
    if folded {
        rooms.retain(|room| kept.keeps(room));
    } else {
        order(&mut rooms);
    }
    rooms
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
        && room.is_listed()
        && !room
            .parent_space_ids
            .iter()
            .any(|parent| known_spaces.contains(parent.as_str()))
}

fn known_spaces(spaces: &[SpaceSummary]) -> HashSet<&str> {
    spaces.iter().map(|space| space.id.as_str()).collect()
}

fn spaces_by_id(spaces: &[SpaceSummary]) -> HashMap<&str, &SpaceSummary> {
    spaces
        .iter()
        .map(|space| (space.id.as_str(), space))
        .collect()
}

fn home_sort_key(room: &RoomSummary) -> String {
    room.title().replace('#', "").to_lowercase()
}

/// A direct chat that the room list shows: every one but those the user
/// closed ("Close DM", #501) that have had no new message since, and those
/// that were replaced.
fn is_listed_dm(room: &RoomSummary) -> bool {
    room.is_direct && room.is_listed()
}

fn is_home_favourite(room: &RoomSummary) -> bool {
    room.is_favourite && !room.is_direct && room.is_listed()
}

pub fn home_favourites<'a>(
    rooms: &'a [RoomSummary],
    folded: bool,
    kept: Kept<'_>,
) -> Vec<&'a RoomSummary> {
    let favourites = rooms
        .iter()
        .filter(|room| is_home_favourite(room))
        .collect();
    category_rooms(favourites, folded, kept, |rooms| {
        rooms.sort_by_cached_key(|room| home_sort_key(room))
    })
}

/// Whether Home shows its "Favourites" category: when it has any.
pub fn shows_home_favourites(rooms: &[RoomSummary]) -> bool {
    rooms.iter().any(is_home_favourite)
}

/// A direct chat in Home's "Favourites" above "Direct Messages".
fn is_favourite_dm(room: &RoomSummary) -> bool {
    is_listed_dm(room) && room.is_favourite
}

/// A direct chat in Home's "Direct Messages": the favourite ones have their
/// own category above it.
fn is_home_dm(room: &RoomSummary) -> bool {
    is_listed_dm(room) && !room.is_favourite
}

/// The direct chats `keep` picks, most recent first (`rooms`' order). Folded,
/// only those `kept` keeps; as in Home's "Rooms", no call room stays in the
/// fold.
fn direct_chats<'a>(
    rooms: &'a [RoomSummary],
    keep: fn(&RoomSummary) -> bool,
    folded: bool,
    kept: Kept<'_>,
) -> Vec<&'a RoomSummary> {
    let direct = rooms.iter().filter(|room| keep(room)).collect();
    let kept = Kept { call: None, ..kept };
    category_rooms(direct, folded, kept, |_| {})
}

pub fn home_direct_messages<'a>(
    rooms: &'a [RoomSummary],
    folded: bool,
    kept: Kept<'_>,
) -> Vec<&'a RoomSummary> {
    direct_chats(rooms, is_home_dm, folded, kept)
}

pub fn home_direct_favourites<'a>(
    rooms: &'a [RoomSummary],
    folded: bool,
    kept: Kept<'_>,
) -> Vec<&'a RoomSummary> {
    direct_chats(rooms, is_favourite_dm, folded, kept)
}

/// Whether Home shows the favourite direct chats' "Favourites": when it has
/// any.
pub fn shows_home_direct_favourites(rooms: &[RoomSummary]) -> bool {
    rooms.iter().any(is_favourite_dm)
}

pub fn space_direct_category(space: &str) -> String {
    space_category(space, "diddy.directs")
}

pub fn space_direct_messages<'a>(
    selection: &RailSelection,
    rooms: &'a [RoomSummary],
    enabled: bool,
    folded: bool,
    kept: Kept<'_>,
) -> Option<Vec<&'a RoomSummary>> {
    let in_space = matches!(selection, RailSelection::Space(_));
    (enabled && in_space && rooms.iter().any(is_listed_dm))
        .then(|| direct_chats(rooms, is_listed_dm, folded, kept))
}

/// Whether Home shows its "Direct Messages" category: when it has any that
/// are not favourites.
pub fn shows_home_direct(rooms: &[RoomSummary]) -> bool {
    rooms.iter().any(is_home_dm)
}

/// Whether Home shows its "Rooms" category: when it has rooms that are not
/// favourites, or neither favourites nor direct chats (favourite or not) to
/// show instead.
/// Folding changes nothing.
pub fn shows_home_rooms(rooms: &[RoomSummary], spaces: &[SpaceSummary]) -> bool {
    let known = known_spaces(spaces);
    rooms
        .iter()
        .any(|room| is_home_room(room, &known) && !room.is_favourite)
        || !(shows_home_favourites(rooms) || rooms.iter().any(is_listed_dm))
}

/// The rows to show for `selection`. Home's "Rooms" lists its rooms A to Z
/// (see [`home_sort_key`]), favourites and direct chats aside (see
/// [`home_favourites`] and [`home_direct_messages`]); a space lists its own
/// rooms under "Rooms" and each sub-space as a category of its own, in the
/// spaces' child order (see [`push_category`]). `toggled` are the categories the user
/// folded or opened (see [`is_folded`]); a folded one still lists the rooms
/// `kept` keeps.
pub fn room_list<'a>(
    selection: &RailSelection,
    rooms: &'a [RoomSummary],
    spaces: &'a [SpaceSummary],
    toggled: &HashSet<String>,
    kept: Kept<'_>,
) -> Vec<ListEntry<'a>> {
    match selection {
        RailSelection::Home => {
            let known = known_spaces(spaces);
            let home = rooms
                .iter()
                .filter(|room| is_home_room(room, &known) && !room.is_favourite)
                .collect();
            let kept = Kept { call: None, ..kept };
            let folded = is_folded(toggled, HOME_ROOMS);
            category_rooms(home, folded, kept, |rooms| {
                rooms.sort_by_cached_key(|room| home_sort_key(room))
            })
            .into_iter()
            .map(|room| ListEntry::Room { room })
            .collect()
        }
        // The Inbox lists its pages, not rooms; the sidebar draws them itself.
        RailSelection::Inbox => Vec::new(),
        RailSelection::Space(id) => {
            let spaces_by_id = spaces_by_id(spaces);
            let Some(&root) = spaces_by_id.get(id.as_str()) else {
                return Vec::new();
            };
            let lookup = Lookup {
                root: &root.id,
                rooms: rooms
                    .iter()
                    .enumerate()
                    .map(|(rank, room)| (room.id.as_str(), (rank, room)))
                    .collect(),
                toggled,
                kept,
            };
            let mut out = Vec::new();
            for space in space_and_sub_spaces(root, &spaces_by_id) {
                push_category(space, &lookup, &mut out);
            }
            out
        }
    }
}

/// What [`push_category`] needs besides the space it lists.
struct Lookup<'a, 'b> {
    /// The selected top-level space, for [`space_category`].
    root: &'b str,
    /// Position (most recent first) and room, in a single lookup.
    rooms: HashMap<&'a str, (usize, &'a RoomSummary)>,
    toggled: &'b HashSet<String>,
    kept: Kept<'b>,
}

/// `root` and every joined space below it, each once, depth first in child
/// order: the categories of its room list. `seen` guards against cycles even
/// though the core already removes them.
fn space_and_sub_spaces<'a>(
    root: &'a SpaceSummary,
    spaces: &HashMap<&str, &'a SpaceSummary>,
) -> Vec<&'a SpaceSummary> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![root];
    while let Some(space) = pending.pop() {
        if !seen.insert(space.id.as_str()) {
            continue;
        }
        out.push(space);
        // Reversed, so the first child comes off the stack first.
        pending.extend(
            space
                .children
                .iter()
                .rev()
                .filter_map(|id| spaces.get(id.as_str()).copied()),
        );
    }
    out
}

/// The IDs of a space and the joined ones below it; none for an unknown space.
pub fn space_and_below(id: &str, spaces: &[SpaceSummary]) -> Vec<String> {
    let by_id: HashMap<_, _> = spaces.iter().map(|s| (s.id.as_str(), s)).collect();
    let Some(root) = by_id.get(id) else {
        return Vec::new();
    };
    space_and_sub_spaces(root, &by_id)
        .into_iter()
        .map(|space| space.id.clone())
        .collect()
}

fn push_category<'a>(
    space: &'a SpaceSummary,
    lookup: &Lookup<'a, '_>,
    out: &mut Vec<ListEntry<'a>>,
) {
    let mut seen = HashSet::new();
    let mut rooms: Vec<_> = space
        .children
        .iter()
        .filter_map(|id| lookup.rooms.get(id.as_str()).copied())
        .filter(|(_, room)| !room.is_direct && room.is_listed() && seen.insert(room.id.as_str()))
        .collect();
    if rooms.is_empty() {
        return;
    }
    let category = space_category(lookup.root, &space.id);
    let folded = is_folded(lookup.toggled, &category);
    if folded {
        rooms.retain(|(_, room)| lookup.kept.keeps(room));
        rooms.sort_unstable_by_key(|(rank, _)| *rank);
    }
    out.push(ListEntry::Header {
        space,
        category,
        collapsed: folded,
    });
    out.extend(rooms.into_iter().map(|(_, room)| ListEntry::Room { room }));
}

pub fn category_title<'a>(space: &'a SpaceSummary, root: &str) -> &'a str {
    if space.id == root {
        diddy_i18n::t!("Rooms")
    } else {
        &space.name
    }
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
                if !room.is_direct && room.is_listed() && seen_rooms.insert(id) {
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

/// Whether Home shows "No Rooms" with actions for finding a first room.
pub fn empty_list(
    selection: &RailSelection,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> bool {
    if *selection != RailSelection::Home {
        return false;
    }
    let known = known_spaces(spaces);
    !rooms
        .iter()
        .any(|room| is_listed_dm(room) || is_home_favourite(room) || is_home_room(room, &known))
}

/// The rooms that make the badge of a rail entry. Home has the direct chats
/// besides its rooms, but not the favourites of a space: those count there.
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
                .filter(|room| is_listed_dm(room) || is_home_room(room, &known))
                .collect()
        }
        RailSelection::Space(id) => SpaceIndex::new(rooms, spaces).rooms_below(id),
        RailSelection::Inbox => Vec::new(),
    }
}

#[cfg(test)]
thread_local! {
    static INDEXES_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Rooms and spaces by ID, built once so that every space on the rail finds
/// its rooms without indexing all of them again.
pub struct SpaceIndex<'r, 's> {
    rooms: HashMap<&'r str, &'r RoomSummary>,
    spaces: HashMap<&'s str, &'s SpaceSummary>,
}

impl<'r, 's> SpaceIndex<'r, 's> {
    pub fn new(rooms: &'r [RoomSummary], spaces: &'s [SpaceSummary]) -> Self {
        #[cfg(test)]
        INDEXES_BUILT.set(INDEXES_BUILT.get() + 1);
        Self {
            rooms: rooms.iter().map(|r| (r.id.as_str(), r)).collect(),
            spaces: spaces_by_id(spaces),
        }
    }

    /// The rooms of a space as [`rooms_of`] lists them; none for an unknown
    /// space.
    pub fn rooms_below(&self, space_id: &str) -> Vec<&'r RoomSummary> {
        self.spaces
            .get(space_id)
            .map(|space| rooms_below(space, &self.rooms, &self.spaces))
            .unwrap_or_default()
    }
}

/// How many rooms of a rail entry have something new the user has not silenced.
pub fn unread_rooms(
    selection: &RailSelection,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> usize {
    rooms_of(selection, rooms, spaces)
        .into_iter()
        .filter(|room| room.is_listed() && !crate::rail::Unread::of(room).is_empty())
        .count()
}

pub fn unread_for(
    selection: &RailSelection,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> Unread {
    Unread::of_listed(&rooms_of(selection, rooms, spaces))
}

/// The phone rail in display order, with the same badges as [`unread_for`].
/// Skip indexing and walking the space graph when no room can contribute.
/// A room with an unknown parent can still be named in a space's children.
pub fn top_level_badges<'s>(
    rooms: &[RoomSummary],
    spaces: &'s [SpaceSummary],
) -> impl Iterator<Item = (&'s SpaceSummary, Unread)> {
    let roots = top_level_spaces(spaces);
    let has_unread = !roots.is_empty()
        && rooms
            .iter()
            .any(|room| !room.is_direct && !Unread::of(room).is_empty() && room.is_listed());
    let mut index = None;
    roots.into_iter().map(move |space| {
        if !has_unread {
            return (space, Unread::default());
        }
        let index = index.get_or_insert_with(|| SpaceIndex::new(rooms, spaces));
        (space, Unread::of_listed(&index.rooms_below(&space.id)))
    })
}

/// The number on an unread badge: capped at "99+", so a busy room's pill
/// keeps its size in the room list and does not cover a rail tile.
pub fn badge_label(count: u64) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// Every invite counts like a mention, on the Inbox's "Invites" row only. As
/// in Cinny, invites are not part of the unread total in the title and tray.
pub fn invite_badge(invites: usize) -> Unread {
    Unread {
        notifications: invites as u64,
        highlights: invites as u64,
    }
}

pub const INBOX_PAGES: [Page; 3] = [Page::Notifications, Page::Invites, Page::Saved];

/// Whether `page` is one of the Inbox's.
pub fn is_inbox_page(page: &Page) -> bool {
    INBOX_PAGES.contains(page)
}

/// Label of an Inbox row, also the title of its page.
pub fn inbox_page_title(page: &Page) -> Option<&'static str> {
    match page {
        Page::Notifications => Some(diddy_i18n::t!("Notifications")),
        Page::Invites => Some(diddy_i18n::t!("Invites")),
        Page::Saved => Some(diddy_i18n::t!("Saved")),
        _ => None,
    }
}

/// Whether the list of `selection` has `room`, folded sections included.
/// Home also lists every direct chat that is not closed and every favourite,
/// also those of a space.
fn lists_room(selection: &RailSelection, room: &RoomSummary, spaces: &[SpaceSummary]) -> bool {
    match selection {
        RailSelection::Home => {
            is_listed_dm(room)
                || is_home_favourite(room)
                || is_home_room(room, &known_spaces(spaces))
        }
        RailSelection::Inbox => false,
        RailSelection::Space(id) => {
            let index = spaces_by_id(spaces);
            index
                .get(id.as_str())
                .is_some_and(|space| space_lists_room(space, room, &index))
        }
    }
}

/// Whether `space` lists `room`, in its own category or that of a sub-space.
fn space_lists_room(
    space: &SpaceSummary,
    room: &RoomSummary,
    spaces: &HashMap<&str, &SpaceSummary>,
) -> bool {
    !room.is_direct
        && space_and_sub_spaces(space, spaces)
            .iter()
            .any(|space| space.children.contains(&room.id))
}

pub fn selection_showing(
    room: &RoomSummary,
    current: &RailSelection,
    spaces: &[SpaceSummary],
) -> RailSelection {
    if lists_room(current, room, spaces) {
        return current.clone();
    }
    top_space_of(room, spaces).map_or(RailSelection::Home, |space| {
        RailSelection::Space(space.id.clone())
    })
}

/// A notification for a channel belongs in its space even if Home also
/// lists it as a favourite. Keep a space already showing a shared channel.
pub fn notification_selection(
    id: &str,
    rooms: &[RoomSummary],
    current: &RailSelection,
    spaces: &[SpaceSummary],
    phone: bool,
) -> Option<RailSelection> {
    let room = rooms.iter().find(|room| room.id == id)?;
    if phone {
        return Some(current.clone());
    }
    if current == &RailSelection::Home
        && let Some(space) = top_space_of(room, spaces)
    {
        return Some(RailSelection::Space(space.id.clone()));
    }
    Some(selection_showing(room, current, spaces))
}

/// The first space on the rail that lists `room`.
pub fn top_space_of<'a>(
    room: &RoomSummary,
    spaces: &'a [SpaceSummary],
) -> Option<&'a SpaceSummary> {
    if room.is_direct || room.parent_space_ids.is_empty() {
        return None;
    }
    // Once for all of them: the welcome page asks this for each of its rooms.
    let index = spaces_by_id(spaces);
    top_level_spaces(spaces)
        .into_iter()
        .find(|space| space_lists_room(space, room, &index))
}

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
/// space opens its lobby and Home the welcome page.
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
        RailSelection::Home => diddy_i18n::t!("Home"),
        RailSelection::Inbox => diddy_i18n::t!("Inbox"),
        RailSelection::Space(id) => spaces
            .iter()
            .find(|space| &space.id == id)
            .map_or(diddy_i18n::t!("Space"), |space| space.name.as_str()),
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

pub fn room_icon(room: &RoomSummary) -> Icon {
    match (room.is_call_room, room.is_public) {
        (true, true) => Icon::VolumeHighGlobe,
        (true, false) => Icon::VolumeHigh,
        (false, true) => Icon::HashGlobe,
        (false, false) => Icon::Hash,
    }
}

pub fn notification_bell(level: NotificationLevel) -> Option<Icon> {
    match level {
        NotificationLevel::Default => None,
        NotificationLevel::AllMessages => Some(Icon::BellRing),
        NotificationLevel::MentionsOnly => Some(Icon::BellPing),
        NotificationLevel::Mute => Some(Icon::BellMute),
    }
}

pub fn shows_typing(typing: bool, active: bool, unread: Unread) -> bool {
    typing && !active && unread.notifications == 0
}

pub fn dm_row_picture<'a>(
    room: &'a RoomSummary,
    partner_picture: Option<&'a str>,
) -> Option<&'a str> {
    if room.is_direct {
        partner_picture
            .filter(|uri| !uri.is_empty())
            .or(room.avatar_url.as_deref())
    } else {
        room.avatar_url.as_deref()
    }
}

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
            Self::ThisDevice => diddy_i18n::t!("Unverified Device"),
            Self::OtherDevices(_) => diddy_i18n::t!("Unverified Devices"),
        }
    }
}

pub fn unverified_shield(status: &EncryptionStatus) -> Option<UnverifiedShield> {
    let other_unverified = status.other_unverified;
    if !status.has_identity || status.device == DeviceVerification::Unknown {
        None
    } else if status.device == DeviceVerification::Unverified {
        Some(UnverifiedShield::ThisDevice)
    } else {
        (other_unverified > 0).then_some(UnverifiedShield::OtherDevices(other_unverified))
    }
}

/// The room row that shows as open: the selected room, unless a page such as
/// Create Chat or a lobby covers it; then that page's nav row is the open one.
pub fn highlighted_room<'a>(selected: Option<&'a str>, page: Option<&Page>) -> Option<&'a str> {
    if page.is_some() { None } else { selected }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_badge_counts_all_accounts_and_a_mention_without_a_notification() {
        let unread = |notifications, highlights| Unread {
            notifications,
            highlights,
        };
        let sum = |accounts: &[Unread]| accounts.iter().copied().sum::<Unread>();
        assert!(sum(&[]).is_empty());
        assert_eq!(sum(&[unread(3, 0), unread(2, 1)]), unread(5, 1));
        assert_eq!(sum(&[unread(3, 0), unread(2, 1)]).count(), 5);
        assert_eq!(unread(0, 1).count(), 1);
    }

    #[test]
    fn badges_stop_counting_at_99() {
        assert_eq!(badge_label(0), "0");
        assert_eq!(badge_label(7), "7");
        assert_eq!(badge_label(99), "99");
        assert_eq!(badge_label(100), "99+");
        assert_eq!(badge_label(1500), "99+");
    }

    use diddy_core::EncryptionStatus;

    #[test]
    fn shield_warns_about_this_session_first() {
        let status = |has_identity, device, other_unverified| EncryptionStatus {
            other_unverified,
            has_identity,
            device,
            ..EncryptionStatus::default()
        };
        let verified = status(true, DeviceVerification::Verified, 2);
        let unverified = status(true, DeviceVerification::Unverified, 2);
        assert_eq!(
            unverified_shield(&status(true, DeviceVerification::Verified, 0)),
            None
        );
        assert_eq!(
            unverified_shield(&verified),
            Some(UnverifiedShield::OtherDevices(2))
        );
        assert_eq!(
            unverified_shield(&unverified),
            Some(UnverifiedShield::ThisDevice)
        );
        // Still loading, or no cross-signing yet: nothing to warn about.
        assert_eq!(
            unverified_shield(&status(true, DeviceVerification::Unknown, 2)),
            None
        );
        assert_eq!(
            unverified_shield(&status(false, DeviceVerification::Unverified, 3)),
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

    #[test]
    fn a_direct_chat_row_shows_the_other_persons_picture() {
        let dm = super::RoomSummary {
            is_direct: true,
            dm_user_id: Some("@bob:x".into()),
            ..Default::default()
        };
        assert_eq!(
            super::dm_row_picture(&dm, Some("mxc://x/bob")),
            Some("mxc://x/bob")
        );
        // Their picture wins over a room picture; without either, the letter.
        let with_room_picture = super::RoomSummary {
            avatar_url: Some("mxc://x/room".into()),
            ..dm.clone()
        };
        assert_eq!(
            super::dm_row_picture(&with_room_picture, Some("mxc://x/bob")),
            Some("mxc://x/bob")
        );
        assert_eq!(
            super::dm_row_picture(&with_room_picture, None),
            Some("mxc://x/room")
        );
        assert_eq!(super::dm_row_picture(&dm, Some("")), None);
        assert_eq!(super::dm_row_picture(&dm, None), None);
        // A group keeps its own picture.
        let group = super::RoomSummary {
            is_direct: false,
            ..with_room_picture
        };
        assert_eq!(
            super::dm_row_picture(&group, Some("mxc://x/bob")),
            Some("mxc://x/room")
        );
    }

    use super::*;

    #[test]
    fn a_page_takes_the_highlight_from_the_room() {
        assert_eq!(highlighted_room(Some("!a"), None), Some("!a"));
        assert_eq!(highlighted_room(None, None), None);
        assert_eq!(highlighted_room(Some("!a"), Some(&Page::CreateChat)), None);
        assert_eq!(
            highlighted_room(Some("!a"), Some(&Page::Lobby("!space".into()))),
            None
        );
    }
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
            dm_avatar_url: None,
            ..Default::default()
        }
    }

    fn space(id: &str, parents: &[&str], children: &[&str]) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            avatar_url: None,
            topic: None,
            name: id.trim_start_matches('!').into(),
            parent_ids: parents.iter().map(|p| p.to_string()).collect(),
            children: children.iter().map(|c| c.to_string()).collect(),
        }
    }

    fn ids(entries: &[ListEntry<'_>]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                ListEntry::Room { room } => room.id.clone(),
                ListEntry::Header {
                    space, collapsed, ..
                } => format!("[{}{}]", space.id, if *collapsed { "+" } else { "-" }),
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
    fn empty_states_follow_the_old_client() {
        let (rooms, spaces) = fixture();
        // Rooms exist: no empty state anywhere.
        assert!(!empty_list(&RailSelection::Home, &rooms, &spaces));
        // Only rooms inside spaces: Home is empty, unless there are DMs.
        let in_spaces: Vec<_> = rooms
            .iter()
            .filter(|room| !room.parent_space_ids.is_empty())
            .cloned()
            .collect();
        assert!(!empty_list(&RailSelection::Home, &in_spaces, &spaces));
        let no_dms: Vec<_> = in_spaces
            .into_iter()
            .filter(|room| !room.is_direct)
            .collect();
        assert!(empty_list(&RailSelection::Home, &no_dms, &spaces));
        // A space keeps its own line; invites are hidden when there are none.
        let space = RailSelection::Space("!top".into());
        assert!(!empty_list(&space, &[], &spaces));
        assert!(!empty_list(&RailSelection::Inbox, &[], &[]));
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
        // The room it showed last, also inside a sub-space.
        assert_eq!(
            restore(&top, Some(RailView::Room("!c".into()))),
            RailView::Room("!c".into())
        );
        assert_eq!(
            restore(&RailSelection::Home, Some(RailView::Room("!loose".into()))),
            RailView::Room("!loose".into())
        );
        // Home lists every direct chat, also one inside a space.
        assert_eq!(
            restore(
                &RailSelection::Home,
                Some(RailView::Room("!dm-in-space".into()))
            ),
            RailView::Room("!dm-in-space".into())
        );
        assert_eq!(
            restore(&top, Some(RailView::Room("!dm-in-space".into()))),
            RailView::Lobby("!top".into())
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
        let list = room_list(
            &RailSelection::Home,
            &rooms,
            &spaces,
            &HashSet::new(),
            Kept::default(),
        );
        assert_eq!(ids(&list), ["!loose"]);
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
        let list = room_list(
            &RailSelection::Home,
            &rooms,
            &[],
            &HashSet::new(),
            Kept::default(),
        );
        assert_eq!(ids(&list), ["!hash", "!b", "!b2", "!upper", "!z"]);
    }

    #[test]
    fn favourites_leave_rooms_and_skip_direct_chats() {
        let (mut rooms, spaces) = fixture();
        for room in &mut rooms {
            // A Home room, a room inside a space and a direct chat.
            room.is_favourite = matches!(room.id.as_str(), "!loose" | "!c" | "!dm");
        }
        rooms[0].name = "Zoo".into();
        let favourites: Vec<_> = home_favourites(&rooms, false, Kept::default())
            .iter()
            .map(|room| room.id.as_str())
            .collect();
        assert_eq!(favourites, ["!c", "!loose"]);
        assert!(shows_home_favourites(&rooms));
        // Home's "Rooms" no longer lists the favourite, and with nothing left
        // the category gives way to "Favourites".
        let list = room_list(
            &RailSelection::Home,
            &rooms,
            &spaces,
            &HashSet::new(),
            Kept::default(),
        );
        assert!(ids(&list).is_empty());
        assert!(!shows_home_rooms(&rooms, &spaces));
        // Neither rooms nor favourites: "Rooms" stays, empty.
        assert!(shows_home_rooms(&[], &[]));
        assert!(!shows_home_favourites(&[]));
        // A favourite inside a space keeps Home from looking empty.
        let only_c: Vec<_> = rooms
            .iter()
            .filter(|room| room.id == "!c")
            .cloned()
            .collect();
        assert!(!empty_list(&RailSelection::Home, &only_c, &spaces));
    }

    #[test]
    fn folded_home_categories_keep_unread_and_open_rooms_by_activity() {
        // Most recent first, as the core sends them.
        let mut rooms = vec![
            room("!quiet-new", &[], false, (0, 0)),
            room("!unread-new", &[], false, (1, 0)),
            room("!open", &[], false, (0, 0)),
            room("!muted", &[], false, (6, 0)),
            room("!mentioned", &[], false, (2, 1)),
            room("!unread-old", &[], false, (3, 0)),
            room("!fav-quiet", &[], false, (0, 0)),
            room("!fav-unread", &[], false, (1, 0)),
        ];
        rooms[0].name = "a".into();
        rooms[5].name = "b".into();
        for room in &mut rooms[3..5] {
            room.notification_level = NotificationLevel::Mute;
        }
        for room in &mut rooms[6..] {
            room.is_favourite = true;
        }
        let kept = Kept {
            selected: Some("!open"),
            call: Some("!quiet-new"),
        };
        let folded = HashSet::from([HOME_ROOMS.to_owned()]);
        let list = room_list(&RailSelection::Home, &rooms, &[], &folded, kept);
        // A muted room only stays for a mention; Home keeps no call room.
        assert_eq!(
            ids(&list),
            ["!unread-new", "!open", "!mentioned", "!unread-old"]
        );
        // Open again: everything, A to Z.
        let list = room_list(&RailSelection::Home, &rooms, &[], &HashSet::new(), kept);
        assert_eq!(ids(&list)[..2], ["!quiet-new", "!unread-old"]);
        assert_eq!(list.len(), 6);
        let favourites = |folded| {
            home_favourites(&rooms, folded, kept)
                .iter()
                .map(|room| room.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(favourites(false), ["!fav-quiet", "!fav-unread"]);
        assert_eq!(favourites(true), ["!fav-unread"]);
        // Folding does not hide the category itself.
        assert!(shows_home_rooms(&rooms, &[]));
    }

    #[test]
    fn categories_fold_by_id() {
        let mut toggled = HashSet::new();
        assert!(!is_folded(&toggled, HOME_ROOMS));
        // The left rooms start folded.
        assert!(is_folded(&toggled, HOME_LEFT_ROOMS));
        toggled.insert(HOME_ROOMS.to_owned());
        toggled.insert(HOME_LEFT_ROOMS.to_owned());
        assert!(is_folded(&toggled, HOME_ROOMS));
        assert!(!is_folded(&toggled, HOME_LEFT_ROOMS));
        assert_eq!(space_category("!top", "!sub"), "!top|!sub");
    }

    #[test]
    fn room_whose_parent_is_gone_falls_back_to_home() {
        let (rooms, _) = fixture();
        let list = room_list(
            &RailSelection::Home,
            &rooms,
            &[],
            &HashSet::new(),
            Kept::default(),
        );
        assert_eq!(ids(&list), ["!a", "!b", "!c", "!loose"]);
    }

    #[test]
    fn home_lists_every_direct_chat_most_recent_first() {
        let (mut rooms, _) = fixture();
        let direct = |rooms: &[RoomSummary], folded, kept| {
            home_direct_messages(rooms, folded, kept)
                .iter()
                .map(|room| room.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            direct(&rooms, false, Kept::default()),
            ["!dm", "!dm-in-space"]
        );
        assert!(shows_home_direct(&rooms));
        // Folded: unread chats and the open one stay, no call room.
        rooms[1].unread_notifications = 0;
        rooms[1].unread_highlights = 0;
        let open = Kept {
            selected: Some("!dm"),
            call: None,
        };
        let call = Kept {
            selected: None,
            call: Some("!dm"),
        };
        assert_eq!(direct(&rooms, true, open), ["!dm", "!dm-in-space"]);
        assert_eq!(direct(&rooms, true, call), ["!dm-in-space"]);
        assert!(!shows_home_direct(&rooms[2..4]));
    }

    #[test]
    fn favourite_direct_chats_get_their_own_category() {
        let (mut rooms, spaces) = fixture();
        rooms[1].is_favourite = true;
        rooms.push(room("!fav-quiet", &[], true, (0, 0)));
        rooms.last_mut().unwrap().is_favourite = true;
        let ids =
            |list: Vec<&RoomSummary>| list.iter().map(|room| room.id.clone()).collect::<Vec<_>>();
        // Most recent first, out of "Direct Messages" and Home's room
        // favourites.
        assert_eq!(
            ids(home_direct_favourites(&rooms, false, Kept::default())),
            ["!dm", "!fav-quiet"]
        );
        assert_eq!(
            ids(home_direct_messages(&rooms, false, Kept::default())),
            ["!dm-in-space"]
        );
        assert!(!ids(home_favourites(&rooms, false, Kept::default())).contains(&"!dm".into()));
        assert!(shows_home_direct_favourites(&rooms));
        // Folded like the others: unread and open chats stay.
        assert_eq!(
            ids(home_direct_favourites(&rooms, true, Kept::default())),
            ["!dm"]
        );
        // With only favourite direct chats, "Direct Messages" goes.
        assert!(!shows_home_direct(&rooms[1..2]));
        assert!(!shows_home_direct_favourites(&rooms[5..6]));
        // A closed one is not listed.
        rooms[1].is_closed = true;
        assert_eq!(
            ids(home_direct_favourites(&rooms, false, Kept::default())),
            ["!fav-quiet"]
        );
        // "Direct Messages in Spaces" keeps every direct chat.
        assert_eq!(
            ids(space_direct_messages(
                &RailSelection::Space("!top".into()),
                &rooms,
                true,
                false,
                Kept::default()
            )
            .unwrap()),
            ["!dm-in-space", "!fav-quiet"]
        );
        // The favourite direct chats keep Home from looking empty.
        assert!(!empty_list(&RailSelection::Home, &rooms[6..], &spaces));
    }

    #[test]
    fn a_replaced_room_is_listed_nowhere() {
        let home = RailSelection::Home;
        let in_space = RailSelection::Space("!s".into());
        let spaces = [space("!s", &[], &["!there", "!new"])];
        let mut rooms = vec![
            room("!home", &[], false, (1, 0)),
            room("!favourite", &[], false, (1, 0)),
            room("!chat", &[], true, (1, 0)),
            room("!there", &["!s"], false, (1, 0)),
        ];
        rooms[1].is_favourite = true;
        let listed = |rooms: &[RoomSummary]| {
            let kept = Kept::default();
            let toggled = HashSet::new();
            let rows = |rail| {
                room_list(rail, rooms, &spaces, &toggled, kept)
                    .iter()
                    .filter(|entry| matches!(entry, ListEntry::Room { .. }))
                    .count()
            };
            rows(&home)
                + rows(&in_space)
                + home_favourites(rooms, false, kept).len()
                + home_direct_messages(rooms, false, kept).len()
        };
        let counted = |rooms: &[RoomSummary]| {
            unread_rooms(&home, rooms, &spaces) + unread_rooms(&in_space, rooms, &spaces)
        };
        assert_eq!((listed(&rooms), counted(&rooms)), (4, 4));
        for room in &mut rooms {
            room.is_replaced = true;
        }
        assert_eq!((listed(&rooms), counted(&rooms)), (0, 0));
        assert!(empty_list(&home, &rooms, &spaces));
    }

    #[test]
    fn closed_direct_chats_are_neither_listed_nor_counted() {
        let rooms = vec![
            RoomSummary {
                is_closed: true,
                ..room("!closed", &[], true, (2, 1))
            },
            room("!open", &[], true, (1, 0)),
        ];
        let listed: Vec<&str> = home_direct_messages(&rooms, false, Kept::default())
            .iter()
            .map(|room| room.id.as_str())
            .collect();
        assert_eq!(listed, ["!open"]);
        assert_eq!(
            unread_for(&RailSelection::Home, &rooms, &[]),
            Unread {
                notifications: 1,
                highlights: 0
            }
        );
        // Home does not come back to a chat closed meanwhile.
        let remembered = RailView::Room("!closed".into());
        assert_eq!(
            view_to_restore(&RailSelection::Home, Some(&remembered), &rooms, &[]),
            RailView::Welcome
        );
        // Only closed chats: Home has nothing to show.
        assert!(!shows_home_direct(&rooms[..1]));
        assert!(empty_list(&RailSelection::Home, &rooms[..1], &[]));
        assert!(!empty_list(&RailSelection::Home, &rooms, &[]));
    }

    #[test]
    fn spaces_list_direct_chats_only_with_the_setting() {
        let (rooms, _) = fixture();
        let ids = |list: Option<Vec<&RoomSummary>>| {
            list.map(|rooms| rooms.iter().map(|room| room.id.clone()).collect::<Vec<_>>())
        };
        let space = RailSelection::Space("!top".into());
        assert_eq!(
            ids(space_direct_messages(
                &space,
                &rooms,
                true,
                false,
                Kept::default()
            )),
            Some(vec!["!dm".to_owned(), "!dm-in-space".to_owned()])
        );
        assert_eq!(
            ids(space_direct_messages(
                &space,
                &rooms,
                false,
                false,
                Kept::default()
            )),
            None
        );
        for elsewhere in [RailSelection::Home, RailSelection::Inbox] {
            assert_eq!(
                ids(space_direct_messages(
                    &elsewhere,
                    &rooms,
                    true,
                    false,
                    Kept::default()
                )),
                None
            );
        }
        let no_direct: Vec<_> = rooms.iter().filter(|r| !r.is_direct).cloned().collect();
        assert_eq!(
            ids(space_direct_messages(
                &space,
                &no_direct,
                true,
                false,
                Kept::default()
            )),
            None
        );
        assert_eq!(space_direct_category("!top"), "!top|diddy.directs");
    }

    #[test]
    fn home_shows_rooms_unless_something_else_fills_it() {
        let only = |direct: bool, favourite: bool| {
            let mut one = room("!one", &[], direct, (0, 0));
            one.is_favourite = favourite;
            vec![one]
        };
        assert!(shows_home_rooms(&only(false, false), &[]));
        assert!(shows_home_rooms(&[], &[]));
        // Only favourites or only direct chats: they take its place.
        assert!(!shows_home_rooms(&only(false, true), &[]));
        assert!(!shows_home_rooms(&only(true, false), &[]));
        // A favourite direct chat counts as a direct chat.
        assert!(!shows_home_rooms(&only(true, true), &[]));
    }

    #[test]
    fn space_lists_its_rooms_under_rooms_then_flat_sub_spaces() {
        let (rooms, spaces) = fixture();
        let list = room_list(
            &RailSelection::Space("!top".into()),
            &rooms,
            &spaces,
            &HashSet::new(),
            Kept::default(),
        );
        assert_eq!(ids(&list), ["[!top-]", "!b", "!a", "[!sub-]", "!c"]);
        let ListEntry::Header {
            space, category, ..
        } = &list[0]
        else {
            panic!("expected a header");
        };
        assert_eq!(category, "!top|!top");
        assert_eq!(category_title(space, "!top"), "Rooms");
        assert_eq!(category_title(&spaces[0], "!top"), "sub");
    }

    #[test]
    fn nested_sub_spaces_are_categories_side_by_side() {
        // !top { !sub { !c, !deep { !d } }, !empty { !not-joined }, !e }.
        let rooms = vec![
            room("!c", &["!sub"], false, (0, 0)),
            room("!d", &["!deep"], false, (0, 0)),
        ];
        let spaces = vec![
            space("!top", &[], &["!sub", "!empty"]),
            space("!sub", &["!top"], &["!c", "!deep"]),
            space("!deep", &["!sub"], &["!d"]),
            space("!empty", &["!top"], &["!not-joined"]),
        ];
        let top = RailSelection::Space("!top".into());
        let list = room_list(&top, &rooms, &spaces, &HashSet::new(), Kept::default());
        // No "Rooms" without rooms of its own, no category for an empty space.
        assert_eq!(ids(&list), ["[!sub-]", "!c", "[!deep-]", "!d"]);
        // Folding a sub-space leaves the one inside it alone.
        let folded = HashSet::from([space_category("!top", "!sub")]);
        let list = room_list(&top, &rooms, &spaces, &folded, Kept::default());
        assert_eq!(ids(&list), ["[!sub+]", "[!deep-]", "!d"]);
    }

    #[test]
    fn folded_category_keeps_unread_open_and_call_rooms_by_activity() {
        // !top { !sub { !c, !quiet, !call, !d } }; most recent first.
        let rooms = vec![
            room("!call", &["!sub"], false, (0, 0)),
            room("!quiet", &["!sub"], false, (0, 0)),
            room("!d", &["!sub"], false, (1, 0)),
            room("!c", &["!sub"], false, (3, 2)),
        ];
        let spaces = vec![
            space("!top", &[], &["!sub"]),
            space("!sub", &["!top"], &["!c", "!quiet", "!call", "!d"]),
        ];
        let top = RailSelection::Space("!top".into());
        let open = room_list(&top, &rooms, &spaces, &HashSet::new(), Kept::default());
        assert_eq!(ids(&open), ["[!sub-]", "!c", "!quiet", "!call", "!d"]);
        let folded = HashSet::from([space_category("!top", "!sub")]);
        let list = room_list(&top, &rooms, &spaces, &folded, Kept::default());
        assert_eq!(ids(&list), ["[!sub+]", "!d", "!c"]);
        let ListEntry::Header { category, .. } = &list[0] else {
            panic!("expected a header");
        };
        assert_eq!(category, "!top|!sub");
        let kept = Kept {
            selected: Some("!quiet"),
            call: Some("!call"),
        };
        let list = room_list(&top, &rooms, &spaces, &folded, kept);
        assert_eq!(ids(&list), ["[!sub+]", "!call", "!quiet", "!d", "!c"]);
        // Folded under another space, the sub-space stays open here.
        let elsewhere = HashSet::from([space_category("!other", "!sub")]);
        let list = room_list(&top, &rooms, &spaces, &elsewhere, Kept::default());
        assert_eq!(list.len(), open.len());
        // The space's own rooms fold under "Rooms".
        let rooms = vec![room("!own", &["!top"], false, (0, 0))];
        let spaces = vec![space("!top", &[], &["!own"])];
        let folded = HashSet::from([space_category("!top", "!top")]);
        let list = room_list(&top, &rooms, &spaces, &folded, Kept::default());
        assert_eq!(ids(&list), ["[!top+]"]);
    }

    #[test]
    fn unknown_space_is_empty() {
        let (rooms, spaces) = fixture();
        let selection = RailSelection::Space("!gone".into());
        assert!(
            room_list(
                &selection,
                &rooms,
                &spaces,
                &HashSet::new(),
                Kept::default()
            )
            .is_empty()
        );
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
        let list = room_list(
            &selection,
            &rooms,
            &spaces,
            &HashSet::new(),
            Kept::default(),
        );
        assert_eq!(ids(&list), ["[!x-]", "!r"]);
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
        // Home: !loose and both direct chats, wherever they are.
        assert_eq!(
            unread(RailSelection::Home),
            Unread {
                notifications: 12,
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
    fn home_badge_skips_closed_chats_and_includes_orphans() {
        let mut closed = room("!closed", &[], true, (7, 2));
        closed.is_closed = true;
        let rooms = [closed, room("!orphan", &["!gone"], false, (3, 1))];
        assert_eq!(
            unread_for(&RailSelection::Home, &rooms, &[]),
            Unread {
                notifications: 3,
                highlights: 1
            }
        );
    }

    #[test]
    fn home_counts_its_direct_chats_among_the_unread_rooms() {
        let (mut rooms, spaces) = fixture();
        // !loose, !dm and !dm-in-space.
        assert_eq!(unread_rooms(&RailSelection::Home, &rooms, &spaces), 3);
        rooms[1].is_closed = true;
        rooms[5].notification_level = NotificationLevel::Mute;
        assert_eq!(unread_rooms(&RailSelection::Home, &rooms, &spaces), 1);
        // !a and !c.
        let top = RailSelection::Space("!top".into());
        assert_eq!(unread_rooms(&top, &rooms, &spaces), 2);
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
    fn phone_badges_share_one_index_and_count_each_room_once_per_space() {
        let (mut rooms, mut spaces) = fixture();
        // Both spaces contain !sub. The second also names !c directly.
        spaces.push(space("!other", &[], &["!sub", "!c"]));
        spaces[0].parent_ids.push("!other".into());
        rooms[2].is_replaced = true; // !a
        rooms[3].unread_notifications = 1; // !b
        rooms[4].notification_level = NotificationLevel::Mute; // !c

        let before = INDEXES_BUILT.get();
        assert_eq!(top_level_badges(&rooms, &[]).count(), 0);
        assert_eq!(INDEXES_BUILT.get(), before);
        let badges: Vec<_> = top_level_badges(&rooms, &spaces).collect();
        assert_eq!(INDEXES_BUILT.get(), before + 1);
        // Both count the mentions in !c. Only the first also counts !b.
        let shared = Unread::of(&rooms[4]);
        let first = Unread {
            notifications: 3,
            highlights: 2,
        };
        assert_eq!(badges, [(&spaces[1], first), (&spaces[2], shared)]);
    }

    #[test]
    fn phone_badges_skip_the_index_until_a_room_can_contribute() {
        let (mut rooms, mut spaces) = fixture();
        spaces.push(space("!other", &[], &["!sub"]));
        rooms[0].unread_notifications = 0;
        rooms[2].is_replaced = true;
        rooms[4].notification_level = NotificationLevel::Mute;
        rooms[4].unread_highlights = 0;
        let before = INDEXES_BUILT.get();
        let empty = [
            (&spaces[1], Unread::default()),
            (&spaces[2], Unread::default()),
        ];
        assert_eq!(top_level_badges(&rooms, &spaces).collect::<Vec<_>>(), empty);
        assert_eq!(INDEXES_BUILT.get(), before);

        rooms[4].unread_highlights = 1;
        let mention = Unread::of(&rooms[4]);
        assert_eq!(
            top_level_badges(&rooms, &spaces).collect::<Vec<_>>(),
            [(&spaces[1], mention), (&spaces[2], mention)]
        );
        assert_eq!(INDEXES_BUILT.get(), before + 1);

        rooms[4].unread_highlights = 0;
        assert_eq!(top_level_badges(&rooms, &spaces).collect::<Vec<_>>(), empty);
        assert_eq!(INDEXES_BUILT.get(), before + 1);
    }

    #[test]
    fn inbox_lists_no_rooms_and_invites_count_as_mentions() {
        let (rooms, spaces) = fixture();
        let list = room_list(
            &RailSelection::Inbox,
            &rooms,
            &spaces,
            &HashSet::new(),
            Kept::default(),
        );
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
        // A direct chat opens in Home, also from a space it belongs to.
        assert_eq!(showing("!dm", RailSelection::Inbox), RailSelection::Home);
        assert_eq!(showing("!dm-in-space", top.clone()), RailSelection::Home);
        assert_eq!(showing("!dm", RailSelection::Home), RailSelection::Home);
        // A space that is gone has no list, and the Inbox lists no rooms.
        let gone = RailSelection::Space("!gone".into());
        assert_eq!(showing("!a", gone), top);
        assert_eq!(showing("!a", RailSelection::Inbox), top);
    }

    #[test]
    fn notification_opens_the_room_its_list_and_its_members_together() {
        use crate::membership_model::{drawer_room, members_shown};
        use crate::waiting_room_model::WaitingRoom;

        let (mut rooms, mut spaces) = fixture();
        spaces.push(space("!other", &[], &["!news", "!a"]));
        rooms.push(room("!news", &["!other"], false, (1, 0)));
        let shared = rooms.iter_mut().find(|room| room.id == "!a").unwrap();
        shared.parent_space_ids.push("!other".into());
        shared.is_favourite = true;
        let home = RailSelection::Home;
        let top = RailSelection::Space("!top".into());
        let other = RailSelection::Space("!other".into());
        for (from, id, expected) in [
            (&top, "!dm-in-space", &home),
            (&home, "!c", &top),
            (&home, "!a", &top),
            (&top, "!news", &other),
            (&other, "!a", &other),
            (&other, "!loose", &home),
        ] {
            let mut waiting = WaitingRoom::default();
            waiting.notify_room(id.into(), None);
            let resolve = |id: &str, listed: &[RoomSummary], phone| {
                notification_selection(id, listed, from, &spaces, phone)
            };
            assert_eq!(
                waiting.take_notification(|id| resolve(id, &[], false)),
                None
            );
            assert_eq!(resolve(id, &rooms, true).as_ref(), Some(from));
            let (selected, rail) = waiting
                .take_notification(|id| resolve(id, &rooms, false))
                .unwrap();
            assert_eq!(&rail, expected);
            assert_eq!(selected.room, id);
            for remembered in [false, true] {
                let shown = members_shown(false, remembered, false, false);
                assert_eq!(
                    drawer_room(shown, None, Some(&selected.room)),
                    remembered.then_some(id)
                );
            }
        }
    }

    #[test]
    fn a_favourite_of_a_space_shows_in_home_too() {
        let (mut rooms, spaces) = fixture();
        for room in &mut rooms {
            room.is_favourite = true;
        }
        for id in ["!a", "!c", "!loose"] {
            let room = rooms.iter().find(|room| room.id == id).unwrap();
            let showing = |current| selection_showing(room, &current, &spaces);
            assert_eq!(showing(RailSelection::Home), RailSelection::Home, "{id}");
            // Home opens it again when the user comes back to it.
            let opened = RailView::Room(id.into());
            assert_eq!(
                view_to_restore(&RailSelection::Home, Some(&opened), &rooms, &spaces),
                opened
            );
        }
        // The welcome page still says where it belongs, and so does the Inbox.
        let room = rooms.iter().find(|room| room.id == "!c").unwrap();
        assert_eq!(top_space_of(room, &spaces).unwrap().id, "!top");
        assert_eq!(
            selection_showing(room, &RailSelection::Inbox, &spaces),
            RailSelection::Space("!top".into())
        );
    }

    #[test]
    fn a_room_of_several_spaces_shows_in_the_first_one() {
        let rooms = [room("!r", &["!x", "!deep"], false, (0, 0))];
        // They contain each other, which must not go on for ever.
        let spaces = [
            space("!empty", &[], &["!deep"]),
            space("!deep", &["!empty", "!deeper"], &["!deeper", "!r"]),
            space("!deeper", &["!deep"], &["!deep"]),
            space("!x", &[], &["!r"]),
        ];
        assert_eq!(
            selection_showing(&rooms[0], &RailSelection::Home, &spaces),
            RailSelection::Space("!empty".into())
        );
        let list = RailSelection::Space("!x".into());
        assert_eq!(selection_showing(&rooms[0], &list, &spaces), list);
    }

    #[test]
    fn titles() {
        let (_, spaces) = fixture();
        assert_eq!(title(&RailSelection::Home, &spaces), "Home");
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

    #[test]
    fn leaving_a_space_closes_its_lobby() {
        let spaces = [space("!s", &[], &[])];
        let lobby = Page::Lobby("!s".into());
        assert!(left_lobby(Some(&lobby), &spaces, &[]));
        assert!(!left_lobby(Some(&lobby), &spaces, &spaces));
        // Not listed yet, as right after signing in.
        assert!(!left_lobby(Some(&lobby), &[], &[]));
        assert!(!left_lobby(Some(&Page::Explore), &spaces, &[]));
        assert!(!left_lobby(None, &spaces, &[]));
    }
}
