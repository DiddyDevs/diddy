//! The rules of the quick switcher (Ctrl/⌘+K) and of the message search page,
//! as plain data and functions so they can be tested without GPUI.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use diddy_core::search::{HISTORY_HITS, HISTORY_ROUNDS};
use diddy_core::{
    HistoryPage, MessageSearchQuery, RoomSummary, SearchHit, SearchOrder, SearchResults,
    SpaceSummary,
};

use crate::membership_model::searched_id;
use crate::name_search::{folded, ranges_of};
use crate::rail::{self, ListEntry, RailSelection, Unread};

/// Whether Escape in a search page's field clears the search instead of
/// leaving the page: while something is typed or a search is shown.
pub fn escape_clears(typed: &str, searched: &str) -> bool {
    !typed.is_empty() || !searched.is_empty()
}

/// The key that searches the messages of the open room, as its menu shows it.
pub fn find_label(mac: bool) -> &'static str {
    if mac { "⌘F" } else { "Ctrl F" }
}

/// The key that opens the quick switcher, as the header field shows it.
pub fn shortcut_label(mac: bool) -> &'static str {
    if mac { "⌘K" } else { "Ctrl K" }
}

/// What a quick switcher entry opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchKind {
    Room,
    Direct,
    Space,
}

impl SwitchKind {
    fn from_prefix(prefix: char) -> Option<Self> {
        match prefix {
            '#' => Some(Self::Room),
            '@' => Some(Self::Direct),
            '*' => Some(Self::Space),
            _ => None,
        }
    }
}

/// What was typed into the quick switcher: the kind a prefix asks for, and
/// the text to look for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchQuery {
    pub kind: Option<SwitchKind>,
    /// Trimmed and [`folded`]; empty lists the recent entries.
    pub text: String,
}

pub fn parse_switch_query(input: &str) -> SwitchQuery {
    let input = input.trim();
    let mut chars = input.chars();
    let kind = chars.next().and_then(SwitchKind::from_prefix);
    let text = if kind.is_some() {
        chars.as_str()
    } else {
        input
    };
    SwitchQuery {
        kind,
        text: folded(text.trim()),
    }
}

/// One room, direct chat or space the quick switcher can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchItem {
    pub id: String,
    pub kind: SwitchKind,
    pub name: String,
    /// The other person's localpart in a direct chat (shown as `@name`).
    pub username: Option<String>,
    /// Their server, shown at the end of the row.
    pub server: Option<String>,
    /// The address of the room, when what was typed is only in that and not in
    /// its name.
    pub address: Option<String>,
    /// The space that lists the room, shown after its name when it is not
    /// [`Self::top_space`].
    pub parent: Option<String>,
    /// The top-level space the room is in, shown at the end of the row like
    /// a chat's server.
    pub top_space: Option<String>,
    pub avatar_url: Option<String>,
    /// Seeds the avatar colour.
    pub avatar_seed: String,
    pub unread: Unread,
    pub is_encrypted: bool,
    pub is_public: bool,
}

/// `@alice:example.org` → (`alice`, `example.org`).
fn split_user_id(user_id: &str) -> (&str, Option<&str>) {
    let rest = user_id.strip_prefix('@').unwrap_or(user_id);
    match rest.split_once(':') {
        Some((local, server)) => (local, Some(server)),
        None => (rest, None),
    }
}

/// Rank borrowed targets before copying display data or walking space parents.
#[derive(Clone, Copy)]
enum Target<'a> {
    Room(&'a RoomSummary),
    Space(&'a SpaceSummary),
}

impl Target<'_> {
    fn kind(self) -> SwitchKind {
        match self {
            Self::Room(room) if room.is_direct => SwitchKind::Direct,
            Self::Room(_) => SwitchKind::Room,
            Self::Space(_) => SwitchKind::Space,
        }
    }

    fn score(self, query: &str) -> Option<MatchScore> {
        match self {
            Self::Space(space) => match_score(&space.name, query),
            Self::Room(room) => {
                let name = match_score(room.title(), query);
                if room.is_direct
                    && let Some(id) = &room.dm_user_id
                {
                    return name.max(match_score(split_user_id(id).0, query));
                }
                name.max(address_score(room, query))
            }
        }
    }
}

fn address_score(room: &RoomSummary, query: &str) -> Option<MatchScore> {
    match_score(searched_id(room.alias.as_deref()?, query), query)
}

fn switch_items<'a>(
    targets: impl Iterator<Item = Target<'a>>,
    spaces: &[SpaceSummary],
) -> Vec<SwitchItem> {
    let mut by_id = HashMap::with_capacity(spaces.len());
    for space in spaces {
        by_id.entry(space.id.as_str()).or_insert(space);
    }
    let find = |id: &str| by_id.get(id).copied();
    let space_name = |id: &str| find(id).map(|space| space.name.clone());
    // Up from the first known parent to a space that has no known parent.
    let top_space = |parent_ids: &[String]| {
        let mut current = parent_ids.iter().find_map(|id| find(id))?;
        let mut seen = vec![current.id.as_str()];
        while let Some(up) = current
            .parent_ids
            .iter()
            .filter_map(|id| find(id))
            .find(|space| !seen.contains(&space.id.as_str()))
        {
            seen.push(up.id.as_str());
            current = up;
        }
        Some(current.name.clone())
    };
    targets
        .map(|target| match target {
            Target::Room(room) => {
                let (username, server) = match room.dm_user_id.as_deref() {
                    Some(user_id) if room.is_direct => {
                        let (local, server) = split_user_id(user_id);
                        (Some(local.to_owned()), server.map(str::to_owned))
                    }
                    _ => (None, None),
                };
                SwitchItem {
                    id: room.id.clone(),
                    kind: target.kind(),
                    name: room.title().to_owned(),
                    username,
                    server,
                    address: None,
                    parent: if room.is_direct {
                        None
                    } else {
                        room.parent_space_ids.iter().find_map(|id| space_name(id))
                    },
                    top_space: if room.is_direct {
                        None
                    } else {
                        top_space(&room.parent_space_ids)
                    },
                    avatar_url: room.avatar_url.clone(),
                    avatar_seed: room.dm_user_id.clone().unwrap_or_else(|| room.id.clone()),
                    unread: Unread::of(room),
                    is_encrypted: room.is_encrypted,
                    is_public: room.is_public,
                }
            }
            Target::Space(space) => SwitchItem {
                id: space.id.clone(),
                kind: SwitchKind::Space,
                name: space.name.clone(),
                username: None,
                server: None,
                address: None,
                parent: space.parent_ids.iter().find_map(|id| space_name(id)),
                top_space: top_space(&space.parent_ids),
                avatar_url: space.avatar_url.clone(),
                avatar_seed: space.id.clone(),
                unread: Unread::default(),
                is_encrypted: false,
                is_public: false,
            },
        })
        .collect()
}

/// Where the user has been, for what the switcher offers with nothing typed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Visited<'a> {
    /// The room on screen.
    pub open: Option<&'a str>,
    /// The rooms visited, the latest first.
    pub recent: &'a [String],
}

impl Visited<'_> {
    /// Neither the room one is in nor a closed chat is somewhere to go.
    fn offers(&self, room: &RoomSummary) -> bool {
        room.is_listed() && self.open != Some(room.id.as_str())
    }

    /// Visited rooms come first, the latest before the others.
    fn rank(&self, room: &RoomSummary) -> usize {
        self.recent
            .iter()
            .position(|id| *id == room.id)
            .unwrap_or(self.recent.len())
    }
}

/// Recent entries shown before anything is typed: at most this many.
const RECENT_LIMIT: usize = 20;
/// Recent entries of the switcher's first view, which also offers actions.
const RECENT_WITH_ACTIONS: usize = 8;
/// Matches shown at most; a few letters match nearly everything.
const RESULT_LIMIT: usize = 50;

/// What the switcher lists for `query`: with no text the rooms and chats
/// `visits` left last, then the most recent ones (all spaces with `*`), else
/// the matches, best first. Entries keep room order followed by space order
/// when they score the same.
pub fn switch_results(
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
    query: &SwitchQuery,
    visits: Visited<'_>,
) -> Vec<SwitchItem> {
    if query.text.is_empty() && query.kind == Some(SwitchKind::Space) {
        return switch_items(spaces.iter().map(Target::Space), spaces);
    }
    let wanted = |target: &Target<'_>| query.kind.is_none_or(|kind| target.kind() == kind);
    if query.text.is_empty() {
        let mut offered: Vec<_> = rooms.iter().filter(|room| visits.offers(room)).collect();
        // Stable: what was not visited keeps the order of the room list.
        offered.sort_by_cached_key(|room| visits.rank(room));
        let offered = offered.into_iter().map(Target::Room).filter(wanted);
        return switch_items(offered.take(RECENT_LIMIT), spaces);
    }
    // The new room of one that was replaced has the same name.
    let rooms = rooms.iter().filter(|room| !room.is_replaced);
    let rooms = rooms.map(Target::Room).filter(wanted);
    let targets = rooms.chain(spaces.iter().map(Target::Space).filter(wanted));
    let mut scored: Vec<_> = targets
        .enumerate()
        .filter_map(|(order, target)| Some((target.score(&query.text)?, order, target)))
        .collect();
    // The original position breaks every tie, including at the cutoff.
    let compare = |a: &(MatchScore, usize, Target<'_>), b: &(MatchScore, usize, Target<'_>)| {
        b.0.cmp(&a.0).then(a.1.cmp(&b.1))
    };
    if scored.len() > RESULT_LIMIT {
        scored.select_nth_unstable_by(RESULT_LIMIT, compare);
        scored.truncate(RESULT_LIMIT);
    }
    scored.sort_unstable_by(compare);
    let found_by_address: Vec<_> = scored
        .iter()
        .map(|(_, _, target)| match target {
            Target::Room(room) if match_score(room.title(), &query.text).is_none() => {
                room.alias.clone().filter(|_| !room.is_direct)
            }
            _ => None,
        })
        .collect();
    let mut items = switch_items(scored.into_iter().map(|(_, _, target)| target), spaces);
    for (item, address) in items.iter_mut().zip(found_by_address) {
        item.address = address;
    }
    items
}

/// What the quick switcher can do besides opening a room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickAction {
    /// Message search for what was typed.
    SearchMessages(String),
    CreateRoom,
    NewMessage,
    JoinAddress,
    Explore,
    Invites,
    Notifications,
    Saved,
    MarkAllRead,
    Settings,
}

impl QuickAction {
    pub fn label(&self) -> String {
        match self {
            Self::SearchMessages(term) => {
                diddy_i18n::t!("Search messages for \"{{term}}\"", term = term)
            }
            Self::CreateRoom => diddy_i18n::t!("Create Room").to_owned(),
            Self::NewMessage => diddy_i18n::t!("New Message").to_owned(),
            Self::JoinAddress => diddy_i18n::t!("Join with Address").to_owned(),
            Self::Explore => diddy_i18n::t!("Explore Community").to_owned(),
            Self::Invites => diddy_i18n::t!("Invites").to_owned(),
            Self::Notifications => diddy_i18n::t!("Notifications").to_owned(),
            Self::Saved => diddy_i18n::t!("Saved messages").to_owned(),
            Self::MarkAllRead => diddy_i18n::t!("Mark all as read").to_owned(),
            Self::Settings => diddy_i18n::t!("Settings").to_owned(),
        }
    }
}

/// Borrow IDs so checking action availability can stop at the first unread room.
pub fn unread_room_ids(rooms: &[RoomSummary]) -> impl Iterator<Item = &String> {
    rooms
        .iter()
        .filter(|room| room.unread_notifications > 0 || room.unread_highlights > 0)
        .map(|room| &room.id)
}

/// What decides which actions are worth offering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActionContext {
    pub invites: usize,
    pub has_unread_rooms: bool,
}

/// The actions for `query`: before anything is typed those of its kind, else
/// those with a word that starts like the text, and always the message search
/// for `typed`.
fn quick_actions(query: &SwitchQuery, typed: &str, context: ActionContext) -> Vec<QuickAction> {
    use QuickAction::*;
    let available = |action: &QuickAction| match action {
        Invites => context.invites > 0,
        MarkAllRead => context.has_unread_rooms,
        _ => true,
    };
    let all = [
        CreateRoom,
        NewMessage,
        JoinAddress,
        Explore,
        Invites,
        Notifications,
        Saved,
        MarkAllRead,
        Settings,
    ]
    .into_iter()
    .filter(available);
    if query.text.is_empty() {
        return match query.kind {
            None => all.collect(),
            Some(SwitchKind::Direct) => vec![NewMessage],
            Some(SwitchKind::Room) => vec![CreateRoom, JoinAddress, Explore],
            Some(SwitchKind::Space) => vec![Explore],
        };
    }
    if query.kind.is_some() {
        return Vec::new();
    }
    all.filter(|action| {
        match_score(&action.label(), &query.text).is_some_and(|score| score.word_start)
    })
    .chain([SearchMessages(typed.to_owned())])
    .collect()
}

/// The heading over a part of the switcher's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Recent,
    Rooms,
    People,
    Spaces,
    Actions,
}

impl Section {
    fn of(kind: SwitchKind) -> Self {
        match kind {
            SwitchKind::Room => Self::Rooms,
            SwitchKind::Direct => Self::People,
            SwitchKind::Space => Self::Spaces,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => diddy_i18n::t!("Recent"),
            Self::Rooms => diddy_i18n::t!("Rooms"),
            Self::People => diddy_i18n::t!("People"),
            Self::Spaces => diddy_i18n::t!("Spaces"),
            Self::Actions => diddy_i18n::t!("Actions"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickEntry {
    Open(Box<SwitchItem>),
    Do(QuickAction),
}

/// What the switcher shows: the entries the selection steps through and the
/// headings between them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickList {
    pub query: SwitchQuery,
    pub entries: Vec<QuickEntry>,
    /// A heading stands before the entry at its index.
    pub headings: Vec<(usize, Section)>,
    /// A room, chat or space is listed.
    pub found: bool,
}

/// The switcher's list for what was typed. Matches are grouped by kind, the
/// kind of the best match first, so Enter opens the best one.
pub fn quick_list(
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
    input: &str,
    context: ActionContext,
    visits: Visited<'_>,
) -> QuickList {
    let query = parse_switch_query(input);
    let mut items = switch_results(rooms, spaces, &query, visits);
    let found = !items.is_empty();
    let mut entries = Vec::new();
    let mut headings = Vec::new();
    if query.text.is_empty() {
        let section = query.kind.map_or(Section::Recent, Section::of);
        if query.kind.is_none() {
            items.truncate(RECENT_WITH_ACTIONS);
        }
        if found {
            headings.push((0, section));
        }
        entries.extend(
            items
                .into_iter()
                .map(|item| QuickEntry::Open(Box::new(item))),
        );
    } else {
        let mut groups: Vec<(SwitchKind, Vec<SwitchItem>)> = Vec::new();
        for item in items {
            match groups.iter_mut().find(|(kind, _)| *kind == item.kind) {
                Some((_, group)) => group.push(item),
                None => groups.push((item.kind, vec![item])),
            }
        }
        for (kind, group) in groups {
            headings.push((entries.len(), Section::of(kind)));
            entries.extend(
                group
                    .into_iter()
                    .map(|item| QuickEntry::Open(Box::new(item))),
            );
        }
    }
    let actions = quick_actions(&query, input.trim(), context);
    if !actions.is_empty() {
        headings.push((entries.len(), Section::Actions));
        entries.extend(actions.into_iter().map(QuickEntry::Do));
    }
    QuickList {
        query,
        entries,
        headings,
        found,
    }
}

/// Where the highlight goes when the list is searched again: on the same
/// entry, so that Enter still opens what was highlighted.
pub fn keep_selected(old: &[QuickEntry], new: &[QuickEntry], selected: usize) -> usize {
    let same = |entry: &QuickEntry| match (old.get(selected), entry) {
        (Some(QuickEntry::Open(old)), QuickEntry::Open(item)) => old.id == item.id,
        (Some(QuickEntry::Do(old)), QuickEntry::Do(action)) => old == action,
        _ => false,
    };
    new.iter()
        .position(same)
        .unwrap_or_else(|| selected.min(new.len().saturating_sub(1)))
}

/// Where the entry `index` sits among the rows, headings included.
pub fn entry_row(headings: &[(usize, Section)], index: usize) -> usize {
    index + headings.iter().filter(|(at, _)| *at <= index).count()
}

/// The quiet text after a name: where a room is, or who a person is. For a room
/// found by its address that address, as nothing else says why it is listed.
pub fn switch_subtitle(item: &SwitchItem) -> Option<String> {
    if item.kind == SwitchKind::Direct {
        let username = item.username.as_ref()?;
        return Some(match &item.server {
            Some(server) => format!("@{username}:{server}"),
            None => format!("@{username}"),
        });
    }
    if item.address.is_some() {
        return item.address.clone();
    }
    match (&item.top_space, &item.parent) {
        (Some(top), Some(parent)) if top != parent => Some(format!("{top} › {parent}")),
        (Some(space), _) | (None, Some(space)) => Some(space.clone()),
        (None, None) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct MatchScore {
    whole_word: bool,
    word_start: bool,
    earlier: Reverse<usize>,
    shorter: Reverse<usize>,
}

/// `None` if `target` does not contain `query` ([`folded`]).
fn match_score(target: &str, query: &str) -> Option<MatchScore> {
    let target = folded(target);
    // Within one folded target, byte offsets and character offsets rank
    // matches identically. Count characters only for the winning match.
    let mut best = None;
    for (at, _) in target.match_indices(query) {
        let before = target[..at].chars().next_back();
        let after = target[at + query.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() || c == '_');
        let word_start = boundary(before);
        let whole_word = word_start && boundary(after);
        best = best.max(Some((whole_word, word_start, Reverse(at))));
        if whole_word {
            // No later occurrence can beat the first whole word.
            break;
        }
    }
    let (whole_word, word_start, Reverse(at)) = best?;
    Some(MatchScore {
        whole_word,
        word_start,
        earlier: Reverse(target[..at].chars().count()),
        shorter: Reverse(target.chars().count()),
    })
}

/// Byte ranges of `text` that contain one of `needles`, compared as names are
/// ([`crate::name_search`]), sorted and merged, for marking matches.
pub fn match_ranges<'a>(
    text: &str,
    needles: impl IntoIterator<Item = &'a str>,
) -> Vec<Range<usize>> {
    let mut ranges = ranges_of(text, needles);
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Moves the keyboard selection of a list of `len` entries by `delta`,
/// wrapping around at both ends.
pub fn step_selection(selected: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (selected as isize + delta).rem_euclid(len as isize) as usize
}

// --- Message search ---------------------------------------------------------

/// Where the message search page was opened from; it decides the rooms that
/// are searched until the user picks others.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SearchScope {
    /// The rooms of Home.
    #[default]
    Home,
    /// The rooms of a space (its ID), sub-spaces included.
    Space(String),
    /// One room (its ID), from its menu.
    Room(String),
}

/// What a search from the keyboard covers: the open room, or else the list of
/// rooms. The Inbox has no search of its own, so there it is Home's.
pub fn scope_on_screen(room: Option<&str>, rail: &RailSelection) -> SearchScope {
    match (room, rail) {
        (Some(room), _) => SearchScope::Room(room.to_owned()),
        (None, RailSelection::Space(id)) => SearchScope::Space(id.clone()),
        (None, _) => SearchScope::Home,
    }
}

/// The rooms a search covers before any are picked: those of Home or of a
/// space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchBase {
    Home,
    Space(String),
}

/// The filter row of the message search page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchFilter {
    pub base: SearchBase,
    /// "Global": every joined room instead of the base's.
    pub global: bool,
    /// Picked rooms; they replace the base or global set.
    pub rooms: Vec<String>,
    pub order: SearchOrder,
}

impl SearchFilter {
    /// The filter a page opened for `scope` starts with. A room is searched
    /// on its own, with the space it is listed in (or Home) as the base;
    /// `rail` is the rail entry open at the time, kept if it lists the room.
    pub fn for_scope(
        scope: &SearchScope,
        rail: &RailSelection,
        rooms: &[RoomSummary],
        spaces: &[SpaceSummary],
    ) -> Self {
        let (base, picked) = match scope {
            SearchScope::Home => (SearchBase::Home, Vec::new()),
            SearchScope::Space(id) => (SearchBase::Space(id.clone()), Vec::new()),
            SearchScope::Room(id) => {
                let base = match rooms.iter().find(|room| &room.id == id) {
                    Some(room) => match rail::selection_showing(room, rail, spaces) {
                        RailSelection::Space(space) => SearchBase::Space(space),
                        _ => SearchBase::Home,
                    },
                    None => SearchBase::Home,
                };
                (base, vec![id.clone()])
            }
        };
        Self {
            base,
            global: false,
            rooms: picked,
            order: SearchOrder::Recent,
        }
    }

    /// Adds a room to the picked ones, or takes it out again.
    pub fn toggle_room(&mut self, room_id: &str) {
        if let Some(at) = self.rooms.iter().position(|id| id == room_id) {
            self.rooms.remove(at);
        } else {
            self.rooms.push(room_id.to_owned());
        }
    }
}

/// A term the quick switcher leaves for the message search of Home, until
/// that page takes it.
#[derive(Clone, Debug, Default)]
pub struct Handoff(Option<String>);

impl Handoff {
    pub fn of(term: String) -> Self {
        Self(Some(term))
    }

    /// The term, if the page of `scope` is the one it is meant for. That page
    /// then searches every room: its picked rooms go, and so does a selection
    /// still being edited (`picking`), which "Save" would bring back.
    pub fn take<P>(
        &mut self,
        scope: &SearchScope,
        filter: &mut SearchFilter,
        picking: &mut Option<P>,
    ) -> Option<String> {
        if *scope != SearchScope::Home {
            return None;
        }
        let term = self.0.take()?;
        filter.global = true;
        filter.rooms.clear();
        picking.take();
        Some(term)
    }
}

/// The name of the base in the filter row: "Home" or the space's name.
pub fn base_label<'a>(base: &SearchBase, spaces: &'a [SpaceSummary]) -> &'a str {
    match base {
        SearchBase::Home => diddy_i18n::t!("Home"),
        SearchBase::Space(id) => rail::title(&RailSelection::Space(id.clone()), spaces),
    }
}

pub fn order_label(order: SearchOrder) -> &'static str {
    match order {
        SearchOrder::Recent => diddy_i18n::tc!("search order", "Recent"),
        SearchOrder::Relevance => diddy_i18n::t!("Relevance"),
    }
}

/// The rooms of the base, in room list order.
fn base_rooms<'a>(
    base: &SearchBase,
    rooms: &'a [RoomSummary],
    spaces: &'a [SpaceSummary],
) -> Vec<&'a RoomSummary> {
    let selection = match base {
        SearchBase::Home => RailSelection::Home,
        SearchBase::Space(id) => RailSelection::Space(id.clone()),
    };
    let mut seen = HashSet::new();
    // Home's favourites are listed in a category of their own.
    let favourites = match base {
        SearchBase::Home => rail::home_favourites(rooms, false, rail::Kept::default()),
        SearchBase::Space(_) => Vec::new(),
    };
    let listed = rail::room_list(
        &selection,
        rooms,
        spaces,
        &HashSet::new(),
        rail::Kept::default(),
    )
    .into_iter()
    .filter_map(|entry| match entry {
        ListEntry::Room { room, .. } => Some(room),
        ListEntry::Header { .. } => None,
    });
    favourites
        .into_iter()
        .chain(listed)
        .filter(|room| seen.insert(room.id.as_str()))
        .collect()
}

/// The rooms "Select Rooms" offers: every joined room with Global on, else
/// those of the base.
pub fn room_choices<'a>(
    filter: &SearchFilter,
    rooms: &'a [RoomSummary],
    spaces: &'a [SpaceSummary],
) -> Vec<&'a RoomSummary> {
    if filter.global {
        rooms.iter().collect()
    } else {
        base_rooms(&filter.base, rooms, spaces)
    }
}

/// The rows of "Select Rooms": where in `rooms` the choices are whose title
/// contains the [`folded`] query `wanted`.
pub fn picker_rows(
    filter: &SearchFilter,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
    wanted: &str,
) -> Vec<usize> {
    let positions: HashMap<&str, usize> = rooms
        .iter()
        .enumerate()
        .map(|(index, room)| (room.id.as_str(), index))
        .collect();
    room_choices(filter, rooms, spaces)
        .into_iter()
        .filter(|room| wanted.is_empty() || folded(room.title()).contains(wanted))
        .filter_map(|room| positions.get(room.id.as_str()).copied())
        .collect()
}

/// The room IDs to send with the search: the picked rooms that are still
/// joined, else everything (an empty list) with Global on, else the base's
/// rooms. `None` when the base has no rooms: an empty list would search every
/// room instead.
pub fn rooms_to_search(
    filter: &SearchFilter,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> Option<Vec<String>> {
    let picked: Vec<String> = filter
        .rooms
        .iter()
        .filter(|id| rooms.iter().any(|room| &&room.id == id))
        .cloned()
        .collect();
    if !picked.is_empty() {
        return Some(picked);
    }
    if filter.global {
        return Some(Vec::new());
    }
    let base: Vec<String> = base_rooms(&filter.base, rooms, spaces)
        .into_iter()
        .map(|room| room.id.clone())
        .collect();
    (!base.is_empty()).then_some(base)
}

/// Where a list of search results stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SearchStatus {
    /// Nothing searched for yet.
    #[default]
    Idle,
    Loading,
    /// There is another page to ask for.
    More,
    End,
    Failed(String),
}

/// A query to send, and the number to hand its answer back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRequest {
    pub generation: u64,
    pub query: MessageSearchQuery,
    /// The one room of `query` is encrypted: the term stays on this device, which searches the
    /// room's history itself.
    pub private: bool,
}

/// Whether a search of `ids` is searched on this device: they are one joined, encrypted room,
/// which the homeserver cannot read anyway.
pub fn is_private(ids: &[String], rooms: &[RoomSummary]) -> bool {
    matches!(ids, [id] if rooms.iter().any(|room| room.id == *id && room.is_encrypted))
}

/// Results of consecutive hits in the same room, shown under one header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultGroup {
    pub room_id: String,
    /// Indices into [`SearchList::hits`].
    pub hits: Range<usize>,
}

/// A server that keeps answering with nothing new, but says there is more, is
/// not asked forever.
const MAX_EMPTY_PAGES: u32 = 5;

/// The results of one search, as far as they have been loaded.
#[cfg_attr(test, derive(Clone))]
#[derive(Debug, Default)]
pub struct SearchList {
    hits: Vec<SearchHit>,
    /// Event IDs in `hits`: the server can list a message again on a later
    /// page (an edit and its original). In a private search also those of all
    /// messages the history had: a preview does not add them any more.
    seen: BTreeSet<String>,
    highlights: Vec<String>,
    query: MessageSearchQuery,
    status: SearchStatus,
    empty_pages: u32,
    /// Changes with every search, so answers to an older one are dropped.
    generation: u64,
    /// Changes with the hits.
    revision: u64,
    /// This search is [`is_private`].
    private: bool,
    /// How far back a private search has looked.
    searched_to_ms: Option<u64>,
    /// Messages a private search could not read.
    unreadable: usize,
    /// Answered rounds of a private search since the user last asked for messages…
    rounds: usize,
    /// …and the messages they added.
    found: usize,
}

impl SearchList {
    pub fn hits(&self) -> &[SearchHit] {
        &self.hits
    }

    /// Another number once the hits may be others, so that what was made of them can be kept
    /// until then.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn status(&self) -> &SearchStatus {
        &self.status
    }

    /// The term the results are for.
    pub fn term(&self) -> &str {
        &self.query.term
    }

    /// Whether the term of this search stays on this device.
    pub fn private(&self) -> bool {
        self.private
    }

    /// When the oldest message a private search has looked at was sent.
    pub fn searched_to_ms(&self) -> Option<u64> {
        self.searched_to_ms
    }

    pub fn unreadable(&self) -> usize {
        self.unreadable
    }

    /// Requiring a fresh submit prevents a scope change from forwarding
    /// a term entered in an encrypted chat to the homeserver.
    pub fn leaving_private_room(&self, picked: &[String], rooms: &[RoomSummary]) -> bool {
        picked != self.query.rooms && is_private(&self.query.rooms, rooms)
    }

    /// The chips, empty state and scope menu replace the picked rooms.
    pub fn change_scope(
        &mut self,
        filter: &mut SearchFilter,
        global: bool,
        term: &str,
        rooms: &[RoomSummary],
        spaces: &[SpaceSummary],
    ) -> Option<SearchRequest> {
        filter.global = global;
        filter.rooms.clear();
        self.refresh(filter, term, rooms, spaces)
    }

    /// Keep the draft in the input, but forget the submitted query until Enter.
    pub fn refresh(
        &mut self,
        filter: &SearchFilter,
        term: &str,
        rooms: &[RoomSummary],
        spaces: &[SpaceSummary],
    ) -> Option<SearchRequest> {
        if self.status == SearchStatus::Idle {
            return None;
        }
        if term.trim() != self.term() || self.leaving_private_room(&filter.rooms, rooms) {
            return self.search("", None, filter.order, rooms);
        }
        self.search(
            term,
            rooms_to_search(filter, rooms, spaces),
            filter.order,
            rooms,
        )
    }

    /// Words to mark in the snippets: what the server matched, else the
    /// words of the term.
    pub fn marks(&self) -> Vec<&str> {
        if self.highlights.iter().any(|word| !word.trim().is_empty()) {
            self.highlights.iter().map(String::as_str).collect()
        } else {
            self.query.term.split_whitespace().collect()
        }
    }

    /// Starts over. An empty term clears the list instead; `rooms` of `None`
    /// means there is nothing to search in. `all` are the rooms of the account.
    pub fn search(
        &mut self,
        term: &str,
        rooms: Option<Vec<String>>,
        order: SearchOrder,
        all: &[RoomSummary],
    ) -> Option<SearchRequest> {
        self.hits.clear();
        self.seen.clear();
        self.highlights.clear();
        self.empty_pages = 0;
        self.searched_to_ms = None;
        self.unreadable = 0;
        self.generation += 1;
        self.revision += 1;
        let no_rooms = rooms.is_none();
        self.query = MessageSearchQuery {
            term: term.trim().to_owned(),
            rooms: rooms.unwrap_or_default(),
            order,
            next_batch: None,
        };
        self.private = !self.query.term.is_empty() && is_private(&self.query.rooms, all);
        if self.private {
            // Marked as it is searched for: the whole term.
            self.highlights.push(self.query.term.clone());
        }
        if self.query.term.is_empty() {
            self.status = SearchStatus::Idle;
            return None;
        }
        if no_rooms {
            self.status = SearchStatus::End;
            return None;
        }
        Some(self.request())
    }

    /// The next page, if there is one and none is on its way.
    pub fn load_more(&mut self) -> Option<SearchRequest> {
        (self.status == SearchStatus::More).then(|| self.request())
    }

    /// Asks again for the page that failed.
    pub fn retry(&mut self) -> Option<SearchRequest> {
        matches!(self.status, SearchStatus::Failed(_)).then(|| self.request())
    }

    /// The next round of a private search, to send as soon as the last one is listed: a click
    /// reads on until it has found enough or used up its rounds.
    pub fn next_round(&mut self) -> Option<SearchRequest> {
        let goes_on = self.private
            && self.status == SearchStatus::More
            && self.rounds < HISTORY_ROUNDS
            && self.found < HISTORY_HITS;
        goes_on.then(|| self.ask())
    }

    /// What the user asked for.
    fn request(&mut self) -> SearchRequest {
        self.rounds = 0;
        self.found = 0;
        self.ask()
    }

    fn ask(&mut self) -> SearchRequest {
        self.status = SearchStatus::Loading;
        SearchRequest {
            generation: self.generation,
            query: self.query.clone(),
            private: self.private,
        }
    }

    /// Whether `generation` is the search shown.
    fn is_current(&self, generation: u64) -> bool {
        generation == self.generation
    }

    /// Whether the answer to `generation` is still wanted.
    fn awaits(&self, generation: u64) -> bool {
        self.is_current(generation) && self.status == SearchStatus::Loading
    }

    /// Shows what this device already has for a private search, loaded or stored, whenever that
    /// is found: before, between or after the pages of the history. It says nothing about how
    /// far the search has looked, and what the history had of a message counts more.
    pub fn preview(&mut self, generation: u64, hits: Vec<SearchHit>) -> bool {
        if !self.is_current(generation) {
            return false;
        }
        self.revision += 1;
        self.add(hits);
        self.newest_first();
        true
    }

    /// Takes the answer to a private request: the next stretch of the room's history. Returns
    /// whether it was still wanted. If so, [`SearchList::next_round`] says how it goes on.
    pub fn apply_history(&mut self, generation: u64, result: Result<HistoryPage, String>) -> bool {
        if !self.awaits(generation) {
            return false;
        }
        self.revision += 1;
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                self.status = SearchStatus::Failed(error);
                return true;
            }
        };
        self.rounds += 1;
        let new = |hit: &&SearchHit| !self.seen.contains(&hit.event_id);
        self.found += page.hits.iter().filter(new).count();
        // A preview may not know that a message was edited or deleted.
        self.hits.retain(|hit| !page.read.contains(&hit.event_id));
        self.seen.retain(|id| !page.read.contains(id));
        self.add(page.hits);
        self.seen.extend(page.read);
        self.newest_first();
        self.unreadable += page.unreadable;
        self.searched_to_ms = self
            .searched_to_ms
            .into_iter()
            .chain(page.searched_to_ms)
            .min();
        let stuck = page.next == self.query.next_batch;
        self.status = match page.next {
            Some(next) if !stuck => {
                self.query.next_batch = Some(next);
                SearchStatus::More
            }
            _ => SearchStatus::End,
        };
        true
    }

    /// An older page can have a newer message than a preview, which had older ones.
    fn newest_first(&mut self) {
        self.hits.sort_by_key(|hit| Reverse(hit.timestamp_ms));
    }

    /// Appends the hits that are not listed yet.
    fn add(&mut self, hits: Vec<SearchHit>) {
        for hit in hits {
            if self.seen.insert(hit.event_id.clone()) {
                self.hits.push(hit);
            }
        }
    }

    /// Takes the answer to a request. Returns whether it was still wanted.
    pub fn apply(&mut self, generation: u64, result: Result<SearchResults, String>) -> bool {
        if !self.awaits(generation) {
            return false;
        }
        self.revision += 1;
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                self.status = SearchStatus::Failed(error);
                return true;
            }
        };
        let before = self.hits.len();
        self.add(page.hits);
        for word in page.highlights {
            if !self.highlights.contains(&word) {
                self.highlights.push(word);
            }
        }
        self.empty_pages = if self.hits.len() == before {
            self.empty_pages + 1
        } else {
            0
        };
        let stuck = page.next_batch == self.query.next_batch || self.empty_pages >= MAX_EMPTY_PAGES;
        self.status = match page.next_batch {
            Some(next) if !stuck => {
                self.query.next_batch = Some(next);
                SearchStatus::More
            }
            _ => SearchStatus::End,
        };
        true
    }

    /// Whether to ask for the next page by itself: a page whose hits were all
    /// seen before shows nothing new, so scrolling would never reach the end.
    pub fn wants_more_now(&self) -> bool {
        self.loads_on_scroll() && self.empty_pages > 0
    }

    /// Whether the next page may be asked for as the end of the list comes near. Not in a private
    /// search, where a rare word would read the whole history of the room: after the rounds of
    /// [`SearchList::next_round`] it waits for a click.
    pub fn loads_on_scroll(&self) -> bool {
        self.status == SearchStatus::More && !self.private
    }

    pub fn groups(&self) -> Vec<ResultGroup> {
        let mut groups: Vec<ResultGroup> = Vec::new();
        for (index, hit) in self.hits.iter().enumerate() {
            match groups.last_mut() {
                Some(group) if group.room_id == hit.room_id => group.hits.end = index + 1,
                _ => groups.push(ResultGroup {
                    room_id: hit.room_id.clone(),
                    hits: index..index + 1,
                }),
            }
        }
        groups
    }
}

/// Above the results: what was searched for.
pub fn results_title(term: &str) -> String {
    diddy_i18n::t!("Results for \"{{term}}\"", term = term)
}

/// Shown when a search found nothing.
pub fn no_results_text(term: &str) -> String {
    diddy_i18n::t!("No results found for \"{{term}}\"", term = term)
}

/// Why nothing is searched although a term was given.
pub const NO_ROOMS_TEXT: &str =
    diddy_i18n::t_mark!("There are no rooms to search here. Pick rooms or search globally.");

/// The server cannot read end-to-end encrypted messages.
pub const ENCRYPTED_NOTE: &str = diddy_i18n::t_mark!(
    "Messages in encrypted rooms are not found: your homeserver cannot read them."
);

/// Instead of it in a search that [`is_private`].
pub const PRIVATE_NOTE: &str = diddy_i18n::t_mark!(
    "Searching on this device. Your homeserver does not see what you search for."
);

/// Under the results of a private search that has not reached the beginning of the room.
pub fn searched_back_to(date: &str) -> String {
    diddy_i18n::t!("Searched back to {{date}}.", date = date)
}

pub fn undecrypted_text(count: usize) -> String {
    diddy_i18n::tn!(
        "{{count}} message could not be decrypted.",
        "{{count}} messages could not be decrypted.",
        count
    )
}

mod rows;
pub use rows::{ListEnd, SearchRow, list_end, place_of, search_rows};

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use diddy_core::NotificationLevel;

    use super::*;

    #[test]
    fn sorting_with_a_draft_waits_for_enter_and_drops_the_old_answer() {
        let mut list = SearchList::default();
        let first = list
            .search("alpha", Some(vec![]), SearchOrder::Recent, &[])
            .unwrap();
        let filter = SearchFilter {
            base: SearchBase::Home,
            global: true,
            rooms: vec![],
            order: SearchOrder::Relevance,
        };
        assert!(list.refresh(&filter, "beta", &[], &[]).is_none());
        assert_eq!(list.status(), &SearchStatus::Idle);
        assert!(!list.apply(first.generation, page(&[], None)));
        assert!(list.refresh(&filter, "beta", &[], &[]).is_none());
        let next = list
            .search("beta", Some(vec![]), filter.order, &[])
            .unwrap();
        assert_eq!(next.query.term, "beta");
        assert_eq!(next.query.order, SearchOrder::Relevance);
    }

    #[test]
    fn scope_chips_replace_picks_even_when_the_underlying_scope_matches() {
        let rooms = [room("!a", "Alpha"), room("!b", "Beta")];
        for global in [false, true] {
            let mut filter = SearchFilter {
                base: SearchBase::Home,
                global,
                rooms: vec!["!a".into()],
                order: SearchOrder::Recent,
            };
            let mut list = SearchList::default();
            list.search("alpha", Some(filter.rooms.clone()), filter.order, &rooms)
                .unwrap();
            let request = list
                .change_scope(&mut filter, global, " alpha ", &rooms, &[])
                .unwrap();
            assert!(filter.rooms.is_empty());
            assert_eq!(request.query.term, "alpha");
            assert_eq!(request.query.rooms.is_empty(), global);
            if !global {
                assert!(request.query.rooms.iter().any(|id| id == "!b"));
            }
        }
    }

    #[test]
    fn loaded_search_requires_submit_before_broadening_scope() {
        let mut private = room("!dm", "Alice");
        private.is_encrypted = true;
        let rooms = [private];
        let mut list = SearchList::default();
        let picked = vec!["!dm".to_owned()];
        list.search("private", Some(picked.clone()), SearchOrder::Recent, &rooms)
            .unwrap();
        assert!(!list.leaving_private_room(&picked, &rooms));
        assert!(list.leaving_private_room(&[], &rooms));
        assert!(list.leaving_private_room(&["!other".into()], &rooms));
    }

    #[test]
    fn search_all_after_no_results_requires_enter_only_for_private_searches() {
        for encrypted in [true, false] {
            let mut room = room("!room", "Room");
            room.is_encrypted = encrypted;
            let rooms = [room];
            let mut filter = SearchFilter {
                base: SearchBase::Home,
                global: true,
                rooms: vec!["!room".into()],
                order: SearchOrder::Recent,
            };
            let mut list = SearchList::default();
            let first = list
                .search("cat", Some(filter.rooms.clone()), filter.order, &rooms)
                .unwrap();
            list.apply(first.generation, page(&[], None));
            assert_eq!(list.status(), &SearchStatus::End);
            let request = list.change_scope(&mut filter, true, "cat", &rooms, &[]);
            assert!(filter.global && filter.rooms.is_empty());
            let request = if encrypted {
                assert!(request.is_none());
                assert_eq!(list.status(), &SearchStatus::Idle);
                assert!(list.term().is_empty());
                let generation = list.generation;
                assert!(list.refresh(&filter, "cat", &rooms, &[]).is_none());
                assert_eq!(list.generation, generation);
                list.search(
                    "cat",
                    rooms_to_search(&filter, &rooms, &[]),
                    filter.order,
                    &rooms,
                )
            } else {
                request
            }
            .unwrap();
            assert_eq!(request.query.term, "cat");
            assert!(request.query.rooms.is_empty());
        }
    }

    /// A private search for "cat" in the encrypted room `!dm`.
    fn private_search() -> (SearchList, SearchRequest) {
        let mut private = room("!dm", "Alice");
        private.is_encrypted = true;
        let mut list = SearchList::default();
        let first = list
            .search(
                " cat ",
                Some(vec!["!dm".into()]),
                SearchOrder::Recent,
                &[private],
            )
            .unwrap();
        (list, first)
    }

    pub(super) fn found_at(event: &str, sent_ms: u64) -> SearchHit {
        SearchHit {
            timestamp_ms: sent_ms,
            ..hit("!dm", event)
        }
    }

    fn history(hits: &[(&str, u64)], next: Option<&str>, to: u64) -> Result<HistoryPage, String> {
        Ok(HistoryPage {
            hits: hits
                .iter()
                .map(|(event, sent_ms)| found_at(event, *sent_ms))
                .collect(),
            next: next.map(str::to_owned),
            searched_to_ms: Some(to),
            unreadable: 2,
            read: hits.iter().map(|(event, _)| (*event).to_owned()).collect(),
        })
    }

    fn listed(list: &SearchList) -> Vec<&str> {
        list.hits()
            .iter()
            .map(|hit| hit.event_id.as_str())
            .collect()
    }

    #[test]
    fn one_joined_encrypted_room_is_searched_on_the_device() {
        let mut private = room("!dm", "Alice");
        private.is_encrypted = true;
        let rooms = [private, room("!open", "Open")];
        let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| (*id).into()).collect() };
        assert!(is_private(&ids(&["!dm"]), &rooms));
        for other in [&[][..], &["!open"], &["!gone"], &["!dm", "!open"]] {
            assert!(!is_private(&ids(other), &rooms), "{other:?}");
        }
        let (list, first) = private_search();
        assert!(first.private && list.private());
        assert_eq!(list.marks(), ["cat"]);
    }

    #[test]
    fn the_history_joins_the_preview_once_and_in_order() {
        let (mut list, first) = private_search();
        assert!(list.preview(
            first.generation,
            vec![found_at("$new", 30), found_at("$old", 10)]
        ));
        assert_eq!(list.status(), &SearchStatus::Loading);
        assert!(list.apply_history(
            first.generation,
            history(&[("$new", 30), ("$mid", 20)], Some("t1"), 20),
        ));
        assert_eq!(listed(&list), ["$new", "$mid", "$old"]);
        assert_eq!(list.status(), &SearchStatus::More);
        assert_eq!((list.searched_to_ms(), list.unreadable()), (Some(20), 2));
        // Scrolling does not ask for older messages.
        assert!(!list.loads_on_scroll() && !list.wants_more_now());
        let older = list.load_more().unwrap();
        assert!(older.private);
        assert_eq!(older.query.next_batch.as_deref(), Some("t1"));
        assert!(list.apply_history(older.generation, history(&[("$oldest", 1)], None, 1)));
        assert_eq!(listed(&list), ["$new", "$mid", "$old", "$oldest"]);
        assert_eq!(list.status(), &SearchStatus::End);
        assert_eq!((list.searched_to_ms(), list.unreadable()), (Some(1), 4));
    }

    #[test]
    fn a_rare_word_reads_five_rounds_per_click() {
        let (mut list, first) = private_search();
        let mut request = Some(first);
        for click in 0..2 {
            for round in 1..=HISTORY_ROUNDS {
                let asked = request.take().unwrap();
                assert!(asked.private);
                let next = format!("t{}", click * HISTORY_ROUNDS + round);
                // How far it got shows while it reads on.
                let to = 100 - (click * HISTORY_ROUNDS + round) as u64;
                assert!(list.apply_history(asked.generation, history(&[], Some(&next), to)));
                assert_eq!(list.searched_to_ms(), Some(to));
                request = list.next_round();
                if let Some(request) = &request {
                    assert_eq!(list.status(), &SearchStatus::Loading);
                    assert_eq!(request.query.next_batch, Some(next));
                }
            }
            assert_eq!(request, None);
            assert_eq!(list.status(), &SearchStatus::More);
            assert!(!list.wants_more_now());
            request = list.load_more();
        }
    }

    #[test]
    fn a_common_word_waits_for_a_click_once_it_has_enough_new_hits() {
        let ids: Vec<String> = (0..=HISTORY_HITS).map(|n| format!("$e{n}")).collect();
        let hits: Vec<(&str, u64)> = ids.iter().map(|id| (id.as_str(), 9)).collect();
        let (mut list, first) = private_search();
        // What the preview had is not new.
        list.preview(
            first.generation,
            vec![found_at("$e0", 9), found_at("$e1", 9)],
        );
        let answer = history(&hits[..HISTORY_HITS], Some("t1"), 9);
        assert!(list.apply_history(first.generation, answer));
        let second = list.next_round().unwrap();
        assert!(list.apply_history(second.generation, history(&hits[1..], Some("t2"), 9)));
        assert_eq!(list.hits().len(), HISTORY_HITS + 1);
        // One is missing to the full number, with the two of the preview.
        let third = list.next_round().unwrap();
        assert!(list.apply_history(third.generation, history(&[("$last", 1)], Some("t3"), 1)));
        assert_eq!(list.next_round(), None);
        assert_eq!(list.status(), &SearchStatus::More);
    }

    #[test]
    fn a_failed_round_keeps_the_ones_before_and_is_asked_again() {
        let (mut list, first) = private_search();
        list.apply_history(first.generation, history(&[("$a", 9)], Some("t1"), 9));
        let second = list.next_round().unwrap();
        assert!(list.apply_history(second.generation, Err("offline".into())));
        assert_eq!(list.next_round(), None);
        assert_eq!(listed(&list), ["$a"]);
        assert_eq!(list.retry(), Some(second));
    }

    #[test]
    fn a_failed_history_page_keeps_the_preview() {
        let (mut list, first) = private_search();
        list.preview(first.generation, vec![found_at("$new", 30)]);
        assert!(list.apply_history(first.generation, Err("offline".into())));
        assert_eq!(listed(&list), ["$new"]);
        assert_eq!(list.status(), &SearchStatus::Failed("offline".into()));
        assert_eq!(list.retry(), Some(first));
    }

    #[test]
    fn stored_messages_join_late_and_do_not_say_how_far_the_search_got() {
        let (mut list, first) = private_search();
        assert!(list.apply_history(first.generation, history(&[("$new", 30)], Some("t1"), 20)));
        // The search waits for a click, or has failed.
        let stored = || vec![found_at("$oldest", 1), found_at("$new", 30)];
        assert_eq!(list.status(), &SearchStatus::More);
        assert!(list.preview(first.generation, stored()));
        assert_eq!(listed(&list), ["$new", "$oldest"]);
        assert_eq!(list.status(), &SearchStatus::More);
        assert_eq!(list.searched_to_ms(), Some(20));
        assert_eq!(
            list.load_more().unwrap().query.next_batch,
            Some("t1".into())
        );

        let (mut list, first) = private_search();
        list.apply_history(first.generation, Err("offline".into()));
        assert!(list.preview(first.generation, stored()));
        assert_eq!(listed(&list), ["$new", "$oldest"]);
        assert_eq!(list.status(), &SearchStatus::Failed("offline".into()));
        assert_eq!(list.searched_to_ms(), None);
    }

    #[test]
    fn the_history_corrects_what_was_stored() {
        // "$edited" has other words by now, and "$deleted" none.
        let stored = || {
            vec![
                found_at("$edited", 30),
                found_at("$deleted", 20),
                found_at("$kept", 10),
            ]
        };
        let corrected = || SearchHit {
            snippet: "another cat".into(),
            ..found_at("$edited", 30)
        };
        let page = || {
            Ok(HistoryPage {
                hits: vec![corrected()],
                next: Some("t1".into()),
                read: ["$edited", "$deleted"].map(str::to_owned).into(),
                ..HistoryPage::default()
            })
        };
        for stored_first in [true, false] {
            let (mut list, first) = private_search();
            if stored_first {
                list.preview(first.generation, stored());
            }
            list.apply_history(first.generation, page());
            if !stored_first {
                list.preview(first.generation, stored());
            }
            assert_eq!(list.hits(), [corrected(), found_at("$kept", 10)]);
        }
    }

    #[test]
    fn a_new_term_drops_the_old_history() {
        let (mut list, first) = private_search();
        list.search("dog", Some(vec!["!dm".into()]), SearchOrder::Recent, &[]);
        assert!(!list.preview(first.generation, vec![found_at("$new", 30)]));
        assert!(!list.apply_history(first.generation, history(&[("$a", 1)], Some("t1"), 1)));
        assert_eq!(list.next_round(), None);
        assert!(list.hits().is_empty());
    }

    #[test]
    fn escape_clears_a_search_before_it_leaves_the_page() {
        assert!(escape_clears("cats", ""));
        assert!(escape_clears("", "cats"));
        assert!(escape_clears(" ", ""));
        assert!(!escape_clears("", ""));
    }

    pub(super) fn room(id: &str, name: &str) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: name.into(),
            alias: None,
            is_direct: false,
            unread_notifications: 0,
            unread_highlights: 0,
            recency: None,
            parent_space_ids: Vec::new(),
            dm_user_id: None,
            dm_display_name: None,
            dm_avatar_url: None,
            avatar_url: None,
            notification_level: NotificationLevel::default(),
            topic: None,
            member_count: 0,
            is_encrypted: false,
            is_public: false,
            is_favourite: false,
            is_call_room: false,
            is_closed: false,
            is_replaced: false,
            latest: None,
        }
    }

    fn dm(id: &str, name: &str, user: &str) -> RoomSummary {
        RoomSummary {
            is_direct: true,
            dm_user_id: Some(user.into()),
            dm_display_name: Some(name.into()),
            ..room(id, "ignored")
        }
    }

    fn in_space(mut room: RoomSummary, space: &str) -> RoomSummary {
        room.parent_space_ids = vec![space.into()];
        room
    }

    fn space(id: &str, name: &str, children: &[&str]) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            name: name.into(),
            avatar_url: None,
            topic: None,
            parent_ids: Vec::new(),
            children: children.iter().map(|c| (*c).to_owned()).collect(),
        }
    }

    fn names(results: &[SwitchItem]) -> Vec<String> {
        results.iter().map(|item| item.name.clone()).collect()
    }

    #[test]
    fn the_shortcut_reads_like_the_platform() {
        assert_eq!(shortcut_label(true), "⌘K");
        assert_eq!(shortcut_label(false), "Ctrl K");
        assert_eq!(find_label(true), "⌘F");
        assert_eq!(find_label(false), "Ctrl F");
    }

    #[test]
    fn the_shortcut_searches_what_is_on_screen() {
        let space = RailSelection::Space("!s".into());
        let room = || SearchScope::Room("!r".into());
        assert_eq!(scope_on_screen(Some("!r"), &space), room());
        assert_eq!(scope_on_screen(Some("!r"), &RailSelection::Home), room());
        assert_eq!(
            scope_on_screen(None, &space),
            SearchScope::Space("!s".into())
        );
        assert_eq!(
            scope_on_screen(None, &RailSelection::Home),
            SearchScope::Home
        );
        assert_eq!(
            scope_on_screen(None, &RailSelection::Inbox),
            SearchScope::Home
        );
    }

    #[test]
    fn prefixes_pick_a_kind() {
        let q = parse_switch_query("  #Rust ");
        assert_eq!(q.kind, Some(SwitchKind::Room));
        assert_eq!(q.text, "rust");
        assert_eq!(parse_switch_query("@ al").kind, Some(SwitchKind::Direct));
        assert_eq!(parse_switch_query("@ al").text, "al");
        assert_eq!(parse_switch_query("*").kind, Some(SwitchKind::Space));
        assert_eq!(parse_switch_query("*").text, "");
        let plain = parse_switch_query("Hello");
        assert_eq!(plain.kind, None);
        assert_eq!(plain.text, "hello");
    }

    #[test]
    fn rooms_in_a_sub_space_name_the_top_space_too() {
        let spaces = [
            space("!top", "Top", &["!sub"]),
            {
                let mut sub = space("!sub", "Sub", &["!r"]);
                sub.parent_ids = vec!["!top".into()];
                sub
            },
            // Parents that point at each other end the walk.
            {
                let mut a = space("!a", "A", &[]);
                a.parent_ids = vec!["!b".into()];
                a
            },
            {
                let mut b = space("!b", "B", &[]);
                b.parent_ids = vec!["!a".into()];
                b
            },
        ];
        let rooms = [in_space(room("!r", "General"), "!sub")];
        let items = switch_items(
            rooms
                .iter()
                .map(Target::Room)
                .chain(spaces.iter().map(Target::Space)),
            &spaces,
        );
        assert_eq!(items[0].parent.as_deref(), Some("Sub"));
        assert_eq!(items[0].top_space.as_deref(), Some("Top"));
        let sub = items.iter().find(|item| item.id == "!sub").unwrap();
        assert_eq!(sub.top_space.as_deref(), Some("Top"));
        let a = items.iter().find(|item| item.id == "!a").unwrap();
        assert!(matches!(a.top_space.as_deref(), Some("A" | "B")));
    }

    #[test]
    fn items_describe_rooms_chats_and_spaces() {
        let spaces = [space("!s", "Rust Space", &["!r"])];
        let rooms = [
            in_space(room("!r", "General"), "!s"),
            dm("!d", "Alice", "@alice:example.org"),
        ];
        let items = switch_items(
            rooms
                .iter()
                .map(Target::Room)
                .chain(spaces.iter().map(Target::Space)),
            &spaces,
        );
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].kind, SwitchKind::Room);
        assert_eq!(items[0].parent.as_deref(), Some("Rust Space"));
        assert_eq!(items[0].top_space.as_deref(), Some("Rust Space"));
        assert_eq!(items[1].top_space, None);
        assert_eq!(items[1].kind, SwitchKind::Direct);
        assert_eq!(items[1].name, "Alice");
        assert_eq!(items[1].username.as_deref(), Some("alice"));
        assert_eq!(items[1].server.as_deref(), Some("example.org"));
        assert_eq!(items[1].avatar_seed, "@alice:example.org");
        assert_eq!(items[2].kind, SwitchKind::Space);
    }

    #[test]
    fn recent_lists_rooms_and_chats_but_spaces_only_on_request() {
        let mut rooms: Vec<RoomSummary> = (0..25)
            .map(|n| room(&format!("!{n}"), &format!("Room {n}")))
            .collect();
        rooms.insert(1, dm("!d", "Alice", "@alice:x"));
        let spaces = [space("!s", "Space", &[])];

        let recent = switch_results(&rooms, &spaces, &parse_switch_query(""), Visited::default());
        assert_eq!(recent.len(), 20);
        assert_eq!(recent[0].name, "Room 0");
        assert_eq!(recent[1].name, "Alice");
        assert!(recent.iter().all(|item| item.kind != SwitchKind::Space));

        assert_eq!(
            names(&switch_results(
                &rooms,
                &spaces,
                &parse_switch_query("@"),
                Visited::default()
            )),
            ["Alice"]
        );
        assert_eq!(
            names(&switch_results(
                &rooms,
                &spaces,
                &parse_switch_query("*"),
                Visited::default()
            )),
            ["Space"]
        );
        let rooms_only = switch_results(
            &rooms,
            &spaces,
            &parse_switch_query("#"),
            Visited::default(),
        );
        assert!(rooms_only.iter().all(|item| item.kind == SwitchKind::Room));
    }

    #[test]
    fn matches_are_ranked_like_the_previous_client() {
        let rooms = [
            room("!1", "Rustaceans"),
            room("!2", "Trust and safety"),
            room("!3", "rust"),
            room("!4", "The Rust room"),
            room("!5", "Python"),
        ];
        let spaces = [];
        let results = switch_results(
            &rooms,
            &spaces,
            &parse_switch_query("RUST"),
            Visited::default(),
        );
        // Whole words first (shorter first), then word starts, then the rest.
        assert_eq!(
            names(&results),
            ["rust", "The Rust room", "Rustaceans", "Trust and safety"]
        );
    }

    #[test]
    fn rooms_are_found_by_their_address_too() {
        let mut lounge = in_space(room("!1", "Living room"), "!s");
        lounge.alias = Some("#lounge:example.org".into());
        let rooms = [lounge, room("!2", "Kitchen")];
        let spaces = [space("!s", "House", &["!1"])];
        let subtitles = |typed: &str| -> Vec<Option<String>> {
            switch_results(
                &rooms,
                &spaces,
                &parse_switch_query(typed),
                Visited::default(),
            )
            .iter()
            .map(switch_subtitle)
            .collect()
        };
        let address = Some("#lounge:example.org".to_owned());
        assert_eq!(subtitles("lounge"), std::slice::from_ref(&address));
        assert_eq!(subtitles("#lounge:example.org"), [address]);
        // Found by its name, a room says where it is.
        assert_eq!(subtitles("living"), [Some("House".to_owned())]);
        // The server alone would find every room on it.
        assert!(subtitles("example").is_empty());
    }

    #[test]
    fn names_are_found_without_their_accents_and_lettering() {
        for (name, typed) in [("Café", "CAFE"), ("Cafe", "café"), ("𝓖𝓪𝓻𝓭𝓮𝓷", "garden")]
        {
            let query = parse_switch_query(typed);
            assert!(match_score(name, &query.text).is_some_and(|score| score.whole_word));
        }
    }

    #[test]
    fn repeated_matches_use_the_first_best_position_in_folded_characters() {
        assert_eq!(
            match_score("猫a ab á a", "a"),
            Some(MatchScore {
                whole_word: true,
                word_start: true,
                earlier: Reverse(6),
                shorter: Reverse(9),
            })
        );
        assert_eq!(
            match_score("猫a ab ac", "a"),
            Some(MatchScore {
                whole_word: false,
                word_start: true,
                earlier: Reverse(3),
                shorter: Reverse(8),
            })
        );
    }

    #[test]
    fn ranking_keeps_the_earliest_ties_after_a_late_better_match() {
        let mut rooms: Vec<_> = (0..100)
            .map(|i| room(&format!("!{i}"), "Rustaceans"))
            .collect();
        rooms.push(room("!best", "Rust"));
        let hits = switch_results(&rooms, &[], &parse_switch_query("rust"), Visited::default());
        assert_eq!(hits.len(), RESULT_LIMIT);
        assert_eq!(hits[0].id, "!best");
        for (index, hit) in hits[1..].iter().enumerate() {
            assert_eq!(hit.id, format!("!{index}"));
        }
    }

    #[test]
    fn space_prefix_without_text_keeps_all_spaces() {
        let spaces: Vec<_> = (0..60)
            .map(|i| space(&format!("!{i}"), "Space", &[]))
            .collect();
        let hits = switch_results(&[], &spaces, &parse_switch_query("*"), Visited::default());
        assert_eq!(hits.len(), spaces.len());
        assert_eq!(hits.last().unwrap().id, "!59");
    }

    #[test]
    fn chats_match_the_username_too() {
        let rooms = [dm("!d", "Bob", "@builder:example.org"), room("!r", "Bobs")];
        let spaces = [];
        assert_eq!(
            names(&switch_results(
                &rooms,
                &spaces,
                &parse_switch_query("build"),
                Visited::default()
            )),
            ["Bob"]
        );
        // Prefixes restrict what is searched.
        assert_eq!(
            names(&switch_results(
                &rooms,
                &spaces,
                &parse_switch_query("#bob"),
                Visited::default()
            )),
            ["Bobs"]
        );
        assert!(
            switch_results(
                &rooms,
                &spaces,
                &parse_switch_query("*bob"),
                Visited::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn ranges_mark_every_match_case_insensitively() {
        assert_eq!(match_ranges("Rust is rusty", ["rust"]), [0..4, 8..12]);
        assert_eq!(match_ranges("abc", ["ab", "bc"]), vec![0..3]);
        assert_eq!(match_ranges("Grüße GRÜSSE", ["grü"]), [0..4, 8..12]);
        assert!(match_ranges("abc", ["", "abcd"]).is_empty());
    }

    #[test]
    fn multiple_marks_merge_in_original_bytes_across_expansions_and_accents() {
        let text = "ßa Jose\u{301}! 𝓐";
        let marks = ["a", "sa", "s", "\u{301}", "JOSÉ", "sa"];
        assert_eq!(match_ranges(text, marks), [0..3, 4..10, 12..16]);
        assert!(match_ranges(text, ["", "\u{200b}"]).is_empty());
    }

    #[test]
    fn selection_wraps_around() {
        assert_eq!(step_selection(0, -1, 3), 2);
        assert_eq!(step_selection(2, 1, 3), 0);
        assert_eq!(step_selection(1, 1, 3), 2);
        assert_eq!(step_selection(0, 1, 0), 0);
    }

    #[test]
    fn scopes_set_up_the_filter() {
        let spaces = [space("!s", "Space", &["!a"])];
        let rooms = [
            in_space(room("!a", "A"), "!s"),
            room("!h", "Home room"),
            dm("!d", "Dee", "@dee:x"),
        ];
        let home =
            SearchFilter::for_scope(&SearchScope::Home, &RailSelection::Home, &rooms, &spaces);
        assert_eq!(home.base, SearchBase::Home);
        assert!(home.rooms.is_empty());
        assert!(!home.global);
        assert_eq!(home.order, SearchOrder::Recent);

        let in_space = SearchFilter::for_scope(
            &SearchScope::Room("!a".into()),
            &RailSelection::Home,
            &rooms,
            &spaces,
        );
        assert_eq!(in_space.base, SearchBase::Space("!s".into()));
        assert_eq!(in_space.rooms, ["!a"]);

        let chat = SearchFilter::for_scope(
            &SearchScope::Room("!d".into()),
            &RailSelection::Home,
            &rooms,
            &spaces,
        );
        assert_eq!(chat.base, SearchBase::Home);
        assert_eq!(chat.rooms, ["!d"]);

        let space_scope = SearchFilter::for_scope(
            &SearchScope::Space("!s".into()),
            &RailSelection::Home,
            &rooms,
            &spaces,
        );
        assert_eq!(base_label(&space_scope.base, &spaces), "Space");
        assert_eq!(base_label(&home.base, &spaces), "Home");
    }

    #[test]
    fn picker_filters_folded_titles_and_keeps_source_indices() {
        let rooms = [room("!a", "Alpha"), room("!b", "Café"), room("!c", "Cafe")];
        let mut filter =
            SearchFilter::for_scope(&SearchScope::Home, &RailSelection::Home, &rooms, &[]);
        filter.global = true;
        assert_eq!(picker_rows(&filter, &rooms, &[], &folded("CAFÉ")), [1, 2]);
    }

    #[test]
    fn the_rooms_to_search_follow_the_filter() {
        let spaces = [space("!s", "Space", &["!a", "!sub"]), {
            let mut sub = space("!sub", "Sub", &["!b"]);
            sub.parent_ids = vec!["!s".into()];
            sub
        }];
        let rooms = [
            in_space(room("!a", "A"), "!s"),
            in_space(room("!b", "B"), "!sub"),
            room("!h", "Home room"),
            dm("!d", "Dee", "@dee:x"),
        ];
        let mut filter = SearchFilter::for_scope(
            &SearchScope::Space("!s".into()),
            &RailSelection::Home,
            &rooms,
            &spaces,
        );
        // Sub-spaces count.
        assert_eq!(
            rooms_to_search(&filter, &rooms, &spaces),
            Some(vec!["!a".to_owned(), "!b".to_owned()])
        );
        assert_eq!(room_choices(&filter, &rooms, &spaces).len(), 2);
        assert_eq!(picker_rows(&filter, &rooms, &spaces, ""), [0, 1]);
        assert!(picker_rows(&filter, &rooms, &spaces, "home").is_empty());

        filter.global = true;
        assert_eq!(rooms_to_search(&filter, &rooms, &spaces), Some(Vec::new()));
        assert_eq!(room_choices(&filter, &rooms, &spaces).len(), 4);
        assert_eq!(picker_rows(&filter, &rooms, &spaces, ""), [0, 1, 2, 3]);
        assert_eq!(picker_rows(&filter, &rooms, &spaces, "home"), [2]);
        assert!(picker_rows(&filter, &rooms, &spaces, "zz").is_empty());

        // Picked rooms win; rooms left since are dropped.
        filter.toggle_room("!h");
        filter.toggle_room("!gone");
        assert_eq!(
            rooms_to_search(&filter, &rooms, &spaces),
            Some(vec!["!h".to_owned()])
        );
        filter.toggle_room("!h");
        filter.toggle_room("!gone");
        assert!(filter.rooms.is_empty());

        // Home without rooms has nothing to search; an empty list would mean
        // every room.
        let home = SearchFilter::for_scope(
            &SearchScope::Home,
            &RailSelection::Home,
            &rooms[..2],
            &spaces,
        );
        assert_eq!(rooms_to_search(&home, &rooms[..2], &spaces), None);
    }

    #[test]
    fn home_search_includes_its_favourites() {
        let spaces = [space("!s", "Space", &["!in"])];
        let favourite = RoomSummary {
            is_favourite: true,
            ..room("!fav", "Favourite")
        };
        let rooms = [
            favourite,
            room("!h", "Home room"),
            in_space(room("!in", "In space"), "!s"),
            dm("!d", "Dee", "@dee:x"),
        ];
        let home =
            SearchFilter::for_scope(&SearchScope::Home, &RailSelection::Home, &rooms, &spaces);
        let mut searched = rooms_to_search(&home, &rooms, &spaces).unwrap();
        searched.sort();
        assert_eq!(searched, ["!fav", "!h"]);
    }

    fn hit(room: &str, event: &str) -> SearchHit {
        SearchHit {
            room_id: room.into(),
            event_id: event.into(),
            sender_id: "@a:x".into(),
            sender_name: "A".into(),
            timestamp_ms: 0,
            snippet: "text".into(),
            trust: None,
        }
    }

    pub(super) fn page(hits: &[(&str, &str)], next: Option<&str>) -> Result<SearchResults, String> {
        Ok(SearchResults {
            hits: hits.iter().map(|(room, event)| hit(room, event)).collect(),
            next_batch: next.map(str::to_owned),
            highlights: vec!["text".into()],
        })
    }

    #[test]
    fn an_empty_term_or_no_rooms_send_nothing() {
        let mut list = SearchList::default();
        assert_eq!(
            list.search("  ", Some(Vec::new()), SearchOrder::Recent, &[]),
            None
        );
        assert_eq!(*list.status(), SearchStatus::Idle);
        assert_eq!(list.search("hi", None, SearchOrder::Recent, &[]), None);
        assert_eq!(*list.status(), SearchStatus::End);
    }

    #[test]
    fn pages_are_appended_grouped_and_deduped() {
        let mut list = SearchList::default();
        let first = list
            .search(
                " text ",
                Some(vec!["!r".into()]),
                SearchOrder::Relevance,
                &[],
            )
            .unwrap();
        assert_eq!(first.query.term, "text");
        assert_eq!(first.query.rooms, ["!r"]);
        assert_eq!(first.query.order, SearchOrder::Relevance);
        assert_eq!(list.load_more(), None);

        assert!(list.apply(
            first.generation,
            page(&[("!a", "$1"), ("!a", "$2"), ("!b", "$3")], Some("t1"))
        ));
        let second = list.load_more().unwrap();
        assert_eq!(second.query.next_batch.as_deref(), Some("t1"));
        assert!(list.apply(
            second.generation,
            page(&[("!b", "$2"), ("!b", "$4"), ("!a", "$5")], None)
        ));
        assert_eq!(*list.status(), SearchStatus::End);
        let groups = list.groups();
        assert_eq!(
            groups,
            [
                ResultGroup {
                    room_id: "!a".into(),
                    hits: 0..2
                },
                ResultGroup {
                    room_id: "!b".into(),
                    hits: 2..4
                },
                ResultGroup {
                    room_id: "!a".into(),
                    hits: 4..5
                },
            ]
        );
        assert_eq!(list.marks(), ["text"]);
    }

    #[test]
    fn stale_answers_are_dropped() {
        let mut list = SearchList::default();
        let old = list
            .search("a", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        let new = list
            .search("b", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        assert!(!list.apply(old.generation, page(&[("!r", "$old")], None)));
        assert!(list.hits().is_empty());
        assert!(list.apply(new.generation, page(&[("!r", "$new")], None)));
        assert!(!list.apply(new.generation, page(&[("!r", "$again")], None)));
        assert_eq!(list.hits().len(), 1);
        assert_eq!(list.term(), "b");
    }

    #[test]
    fn failures_can_be_retried_and_empty_pages_load_on() {
        let mut list = SearchList::default();
        let first = list
            .search("a", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        list.apply(first.generation, Err("offline".into()));
        assert_eq!(*list.status(), SearchStatus::Failed("offline".into()));
        assert_eq!(list.load_more(), None);
        let again = list.retry().unwrap();
        list.apply(again.generation, page(&[("!r", "$1")], Some("t1")));
        assert!(!list.wants_more_now());
        let next = list.load_more().unwrap();
        // Only repeats: nothing new to scroll to, so the next page comes by
        // itself.
        list.apply(next.generation, page(&[("!r", "$1")], Some("t2")));
        assert!(list.wants_more_now());
        // Until the server has gone in circles for too long.
        let mut request = list.load_more().unwrap();
        for token in 3.. {
            list.apply(request.generation, page(&[], Some(&format!("t{token}"))));
            match list.load_more() {
                Some(next) => request = next,
                None => break,
            }
        }
        assert_eq!(*list.status(), SearchStatus::End);
    }

    fn shown(list: &QuickList) -> Vec<String> {
        list.entries
            .iter()
            .map(|entry| match entry {
                QuickEntry::Open(item) => item.name.clone(),
                QuickEntry::Do(action) => format!("> {action:?}"),
            })
            .collect()
    }

    fn sections(list: &QuickList) -> Vec<Section> {
        list.headings.iter().map(|(_, section)| *section).collect()
    }

    #[test]
    fn mark_all_read_borrows_ids_for_both_kinds_of_unread_room_in_order() {
        let mut rooms = [room("!a", "A"), room("!b", "B"), room("!c", "C")];
        assert!(unread_room_ids(&rooms).next().is_none());
        rooms[1].unread_highlights = 1;
        rooms[2].unread_notifications = 2;
        let mut ids = unread_room_ids(&rooms);
        assert!(ids.next().is_some_and(|id| std::ptr::eq(id, &rooms[1].id)));
        assert_eq!(ids.next(), Some(&rooms[2].id));
        assert_eq!(ids.next(), None);
    }

    #[test]
    fn the_first_view_has_recent_rooms_and_every_action_that_applies() {
        let rooms: Vec<RoomSummary> = (0..30)
            .map(|i| room(&format!("!{i}"), &format!("room {i}")))
            .collect();
        let list = quick_list(
            &rooms,
            &[],
            "",
            ActionContext::default(),
            Visited::default(),
        );
        assert_eq!(sections(&list), [Section::Recent, Section::Actions]);
        assert_eq!(list.headings[1].0, RECENT_WITH_ACTIONS);
        let actions = &shown(&list)[RECENT_WITH_ACTIONS..];
        assert!(!actions.contains(&"> Invites".to_owned()));
        assert!(!actions.contains(&"> MarkAllRead".to_owned()));
        assert!(actions.contains(&"> Saved".to_owned()));

        let context = ActionContext {
            invites: 2,
            has_unread_rooms: true,
        };
        let actions = shown(&quick_list(&[], &[], "", context, Visited::default()));
        assert!(actions.contains(&"> Invites".to_owned()));
        assert!(actions.contains(&"> MarkAllRead".to_owned()));
    }

    #[test]
    fn a_prefix_lists_its_whole_kind_with_the_actions_for_it() {
        let rooms: Vec<RoomSummary> = (0..12)
            .map(|i| room(&format!("!{i}"), &format!("room {i}")))
            .collect();
        let list = quick_list(
            &rooms,
            &[],
            "#",
            ActionContext::default(),
            Visited::default(),
        );
        assert_eq!(sections(&list), [Section::Rooms, Section::Actions]);
        assert_eq!(list.headings[1].0, 12);
        assert_eq!(
            &shown(&list)[12..],
            ["> CreateRoom", "> JoinAddress", "> Explore"]
        );
        let list = quick_list(
            &rooms,
            &[],
            "@",
            ActionContext::default(),
            Visited::default(),
        );
        assert_eq!(shown(&list), ["> NewMessage"]);
        assert!(!list.found);
    }

    #[test]
    fn matches_are_grouped_with_the_best_kind_first() {
        let rooms = vec![
            room("!a", "the art of tea"),
            dm("!b", "Tea Smith", "@tea:x.org"),
            room("!c", "team"),
        ];
        let spaces = vec![space("!s", "Teapots", &[])];
        let list = quick_list(
            &rooms,
            &spaces,
            "tea",
            ActionContext::default(),
            Visited::default(),
        );
        assert_eq!(
            sections(&list),
            [
                Section::People,
                Section::Rooms,
                Section::Spaces,
                Section::Actions
            ]
        );
        // The message search keeps the text as typed.
        assert_eq!(
            shown(&quick_list(
                &[],
                &[],
                " TeA ",
                ActionContext::default(),
                Visited::default()
            )),
            ["> SearchMessages(\"TeA\")"]
        );
    }

    #[test]
    fn actions_are_found_by_the_start_of_their_words() {
        let context = ActionContext::default();
        let found = shown(&quick_list(&[], &[], "sett", context, Visited::default()));
        assert_eq!(found, ["> Settings", "> SearchMessages(\"sett\")"]);
        // Inside a word is not enough.
        let found = shown(&quick_list(&[], &[], "ttin", context, Visited::default()));
        assert_eq!(found, ["> SearchMessages(\"ttin\")"]);
        // A prefix asks for rooms, chats or spaces only.
        assert!(shown(&quick_list(&[], &[], "#sett", context, Visited::default())).is_empty());
    }

    #[test]
    fn with_nothing_typed_the_visited_rooms_come_first() {
        let closed = |mut room: RoomSummary| {
            room.is_closed = true;
            room
        };
        let rooms = [
            room("!a", "a"),
            room("!b", "b"),
            closed(dm("!c", "c", "@c:x.org")),
            room("!d", "d"),
            room("!e", "e"),
        ];
        let recent = ["!d", "!c", "!gone", "!b"].map(str::to_owned);
        let visits = Visited {
            open: Some("!d"),
            recent: &recent,
        };
        let list = |typed: &str| {
            names(&switch_results(
                &rooms,
                &[],
                &parse_switch_query(typed),
                visits,
            ))
        };
        // Neither the open room nor the closed chat.
        assert_eq!(list(""), ["b", "a", "e"]);
        assert_eq!(list("#"), ["b", "a", "e"]);
        // With a name typed both are found.
        assert_eq!(list("c"), ["c"]);
        assert_eq!(list("d"), ["d"]);
    }

    #[test]
    fn a_visited_room_is_listed_however_far_down_it_is() {
        let rooms: Vec<RoomSummary> = (0..30)
            .map(|i| room(&format!("!{i}"), &format!("room {i}")))
            .collect();
        let recent = ["!29".to_owned()];
        let visits = Visited {
            open: None,
            recent: &recent,
        };
        let list = quick_list(&rooms, &[], "", ActionContext::default(), visits);
        assert_eq!(list.headings[1].0, RECENT_WITH_ACTIONS);
        assert_eq!(shown(&list)[..2], ["room 29", "room 0"]);
        let all = switch_results(&rooms, &[], &parse_switch_query("#"), visits);
        assert_eq!(all.len(), RECENT_LIMIT);
    }

    #[test]
    fn the_highlight_stays_on_its_entry_when_the_list_changes() {
        let list = |ids: &[&str]| {
            let rooms: Vec<RoomSummary> = ids.iter().map(|id| room(id, id)).collect();
            quick_list(
                &rooms,
                &[],
                "",
                ActionContext::default(),
                Visited::default(),
            )
            .entries
        };
        let old = list(&["!a", "!b", "!c"]);
        // Reordered by a message.
        assert_eq!(keep_selected(&old, &list(&["!c", "!a", "!b"]), 1), 2);
        // An action.
        assert_eq!(keep_selected(&old, &list(&["!a"]), 3), 1);
        // Gone: the same place, or the last there is.
        assert_eq!(keep_selected(&old, &list(&["!a", "!c"]), 1), 1);
        let last = list(&[]).len() - 1;
        assert_eq!(keep_selected(&old, &list(&[]), 40), last);
        assert_eq!(keep_selected(&old, &[], 2), 0);
    }

    #[test]
    fn headings_push_the_rows_down() {
        let headings = [(0, Section::Recent), (2, Section::Actions)];
        assert_eq!(entry_row(&headings, 0), 1);
        assert_eq!(entry_row(&headings, 1), 2);
        assert_eq!(entry_row(&headings, 2), 4);
    }

    #[test]
    fn the_quiet_text_says_where_a_room_is_and_who_a_person_is() {
        let spaces = vec![
            space("!top", "Studio", &["!sub"]),
            SpaceSummary {
                parent_ids: vec!["!top".into()],
                ..space("!sub", "Clients", &[])
            },
        ];
        let rooms = vec![
            in_space(room("!a", "acme"), "!sub"),
            in_space(room("!g", "general"), "!top"),
            dm("!d", "Mia", "@mia:x.org"),
            room("!o", "orphan"),
        ];
        let list = switch_results(&rooms, &spaces, &parse_switch_query(""), Visited::default());
        let texts: Vec<Option<String>> = list.iter().map(switch_subtitle).collect();
        assert_eq!(
            texts,
            [
                Some("Studio › Clients".to_owned()),
                Some("Studio".to_owned()),
                Some("@mia:x.org".to_owned()),
                None
            ]
        );
    }

    #[test]
    fn marks_fall_back_to_the_term() {
        let mut list = SearchList::default();
        let request = list
            .search("two words", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        assert_eq!(list.marks(), ["two", "words"]);
        list.apply(
            request.generation,
            Ok(SearchResults {
                hits: Vec::new(),
                next_batch: None,
                highlights: vec!["word".into()],
            }),
        );
        assert_eq!(list.marks(), ["word"]);
    }

    #[test]
    fn wording() {
        assert_eq!(results_title("cat"), "Results for \"cat\"");
        assert_eq!(no_results_text("cat"), "No results found for \"cat\"");
        assert_eq!(order_label(SearchOrder::Recent), "Recent");
        assert_eq!(order_label(SearchOrder::Relevance), "Relevance");
    }
}
