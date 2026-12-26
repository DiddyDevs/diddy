//! The lobby of a space as plain data: which levels are loaded, and the
//! sections that makes — the space's own rooms first, then one section per
//! sub-space — flattened into the rows the view draws.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use diddy_core::{ChildEntry, SpaceChild, SpaceChildren};
use diddy_i18n::t;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LevelStatus {
    /// A page is on its way.
    #[default]
    Loading,
    /// There is another page to ask for.
    More,
    Done,
    Failed(String),
}

/// What is directly in one space, as far as it has been loaded.
#[derive(Clone, Debug, Default)]
struct Level {
    children: Vec<SpaceChild>,
    status: LevelStatus,
    /// Which load the level waits for; answers to older ones are dropped.
    generation: u64,
    /// Set while the level is loaded again behind what it shows: the status
    /// it had before.
    refreshing: Option<LevelStatus>,
}

/// A page to load, and the number to hand it back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelRequest {
    pub space_id: String,
    /// Start again at the first page.
    pub restart: bool,
    pub generation: u64,
}

/// How a sub-space is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listed<'a> {
    pub child: &'a SpaceChild,
    /// The space that lists it.
    pub parent: &'a str,
}

/// What follows the rooms of an open section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail<'a> {
    Loading,
    /// There is another page to ask for.
    More,
    Failed(&'a str),
    /// The space has no rooms that we may see.
    NoRooms,
}

/// A space of the lobby with the rooms directly in it.
#[derive(Debug, PartialEq, Eq)]
pub struct Section<'a> {
    pub space_id: &'a str,
    /// `None` for the lobby's own space.
    pub listed: Option<Listed<'a>>,
    pub open: bool,
    /// In the space's order. Empty while the section is closed.
    pub rooms: Vec<&'a SpaceChild>,
    pub tail: Option<Tail<'a>>,
}

/// One row of the lobby below the hero. The numbers index into the sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LobbyRow {
    Header(usize),
    Room { section: usize, room: usize },
    Tail(usize),
}

#[derive(Clone, Debug)]
pub struct SpaceTree {
    root: String,
    levels: HashMap<String, Level>,
    generation: u64,
}

impl SpaceTree {
    /// A tree of `root`, with the request for its first page.
    pub fn new(root: String) -> (Self, LevelRequest) {
        let mut tree = Self {
            root: root.clone(),
            levels: HashMap::new(),
            generation: 0,
        };
        let request = tree.request(&root, true);
        (tree, request)
    }

    fn request(&mut self, space_id: &str, restart: bool) -> LevelRequest {
        self.generation += 1;
        let level = self.levels.entry(space_id.to_owned()).or_default();
        level.status = LevelStatus::Loading;
        level.generation = self.generation;
        level.refreshing = None;
        if restart {
            level.children.clear();
        }
        LevelRequest {
            space_id: space_id.to_owned(),
            restart,
            generation: self.generation,
        }
    }

    /// The next page of a level, or another try at the one that failed.
    pub fn load_more(&mut self, space_id: &str) -> Option<LevelRequest> {
        let level = self.levels.get(space_id)?;
        let restart = match level.status {
            LevelStatus::More => false,
            LevelStatus::Failed(_) => level.children.is_empty(),
            LevelStatus::Loading | LevelStatus::Done => return None,
        };
        Some(self.request(space_id, restart))
    }

    /// Loads a level again because it changed. Nothing to do if it was never
    /// loaded.
    pub fn reload(&mut self, space_id: &str) -> Option<LevelRequest> {
        self.levels
            .contains_key(space_id)
            .then(|| self.request(space_id, true))
    }

    /// Loads a level again but keeps showing it until the new one is there.
    pub fn refresh(&mut self, space_id: &str) -> Option<LevelRequest> {
        let level = self.levels.get(space_id)?;
        let before = level.refreshing.clone().unwrap_or(level.status.clone());
        let request = self.request(space_id, false);
        self.levels.get_mut(space_id)?.refreshing = Some(before);
        Some(LevelRequest {
            restart: true,
            ..request
        })
    }

    /// Marks a child as suggested, ahead of the server saying so.
    pub fn set_suggested(&mut self, space_id: &str, child_id: &str, suggested: bool) {
        if let Some(level) = self.levels.get_mut(space_id)
            && let Some(child) = level.children.iter_mut().find(|c| c.room_id == child_id)
        {
            child.suggested = suggested;
        }
    }

    /// Puts a child where it was moved to, ahead of the server saying so:
    /// after `after` in `to`, or first.
    pub fn move_child(&mut self, from: &str, to: &str, child_id: &str, after: Option<&str>) {
        let Some(level) = self.levels.get_mut(from) else {
            return;
        };
        let Some(index) = level.children.iter().position(|c| c.room_id == child_id) else {
            return;
        };
        let child = level.children.remove(index);
        let Some(level) = self.levels.get_mut(to) else {
            return;
        };
        level.children.retain(|c| c.room_id != child_id);
        let at = after
            .and_then(|after| level.children.iter().position(|c| c.room_id == after))
            .map_or(0, |index| index + 1);
        level.children.insert(at, child);
    }

    /// Takes a child out, ahead of the server saying so.
    pub fn remove_child(&mut self, space_id: &str, child_id: &str) {
        if let Some(level) = self.levels.get_mut(space_id) {
            level.children.retain(|child| child.room_id != child_id);
        }
    }

    /// Loads every level again.
    pub fn reload_all(&mut self) -> Vec<LevelRequest> {
        let mut ids: Vec<String> = self.levels.keys().cloned().collect();
        ids.sort();
        ids.iter().map(|id| self.request(id, true)).collect()
    }

    /// Takes a loaded page. Returns whether it was still wanted.
    pub fn apply(&mut self, request: &LevelRequest, result: Result<SpaceChildren, String>) -> bool {
        let Some(level) = self.levels.get_mut(&request.space_id) else {
            return false;
        };
        if level.generation != request.generation || level.status != LevelStatus::Loading {
            return false;
        }
        let refreshing = level.refreshing.take();
        match result {
            Ok(page) => {
                if refreshing.is_some() {
                    level.children.clear();
                }
                for child in page.children {
                    if !level
                        .children
                        .iter()
                        .any(|known| known.room_id == child.room_id)
                    {
                        level.children.push(child);
                    }
                }
                level.status = if page.end_reached {
                    LevelStatus::Done
                } else {
                    LevelStatus::More
                };
            }
            // What is shown stays; the next change tries again. A refresh
            // that replaced a load still under way has nothing to fall back
            // to: nobody answers that load any more.
            Err(error) => {
                level.status = refreshing
                    .filter(|before| *before != LevelStatus::Loading)
                    .unwrap_or(LevelStatus::Failed(error));
            }
        }
        true
    }

    /// The lobby's own space, then every sub-space under the one that lists
    /// it first, in each space's order. `open` says which sections show
    /// their rooms; the sub-spaces of a closed one keep their own sections.
    /// A space that is listed twice, or in itself, appears once.
    pub fn sections(&self, open: impl Fn(&str) -> bool) -> Vec<Section<'_>> {
        let mut sections = Vec::new();
        let mut seen = HashSet::new();
        self.push_section(&self.root, None, &open, &mut seen, &mut sections);
        sections
    }

    fn push_section<'a>(
        &'a self,
        space_id: &'a str,
        listed: Option<Listed<'a>>,
        open: &dyn Fn(&str) -> bool,
        seen: &mut HashSet<&'a str>,
        sections: &mut Vec<Section<'a>>,
    ) {
        if !seen.insert(space_id) {
            return;
        }
        let level = self.levels.get(space_id);
        let open_here = open(space_id);
        let children = level.map_or(&[][..], |level| level.children.as_slice());
        let rooms: Vec<&SpaceChild> = if open_here {
            children.iter().filter(|child| !child.is_space).collect()
        } else {
            Vec::new()
        };
        // A level being refreshed still looks as it did.
        let status = level.map(|level| level.refreshing.as_ref().unwrap_or(&level.status));
        let tail = match status {
            _ if !open_here => None,
            None | Some(LevelStatus::Loading) => Some(Tail::Loading),
            Some(LevelStatus::More) => Some(Tail::More),
            Some(LevelStatus::Failed(error)) => Some(Tail::Failed(error)),
            Some(LevelStatus::Done) => rooms.is_empty().then_some(Tail::NoRooms),
        };
        sections.push(Section {
            space_id,
            listed,
            open: open_here,
            rooms,
            tail,
        });
        for child in children.iter().filter(|child| child.is_space) {
            let listed = Listed {
                child,
                parent: space_id,
            };
            self.push_section(&child.room_id, Some(listed), open, seen, sections);
        }
    }

    /// What to load so that every open section has its rooms. Call it again
    /// when a page arrived: it may list further sub-spaces.
    pub fn load_open(&mut self, open: impl Fn(&str) -> bool) -> Vec<LevelRequest> {
        let missing: Vec<String> = self
            .sections(open)
            .iter()
            .filter(|section| section.open && !self.levels.contains_key(section.space_id))
            .map(|section| section.space_id.to_owned())
            .collect();
        missing.iter().map(|id| self.request(id, true)).collect()
    }
}

/// Every row from the top down: each section's header, its rooms, and what
/// comes after them.
pub fn lobby_rows(sections: &[Section]) -> Vec<LobbyRow> {
    let mut rows = Vec::new();
    for (index, section) in sections.iter().enumerate() {
        rows.push(LobbyRow::Header(index));
        rows.extend((0..section.rooms.len()).map(|room| LobbyRow::Room {
            section: index,
            room,
        }));
        if section.tail.is_some() {
            rows.push(LobbyRow::Tail(index));
        }
    }
    rows
}

/// A name for what a row shows, which stays the same while rows around it
/// come and go.
pub fn row_key(sections: &[Section], row: LobbyRow) -> String {
    match row {
        LobbyRow::Header(section) => format!("header {}", sections[section].space_id),
        LobbyRow::Room { section, room } => {
            let section = &sections[section];
            format!("room {} {}", section.space_id, section.rooms[room].room_id)
        }
        LobbyRow::Tail(section) => format!("tail {}", sections[section].space_id),
    }
}

/// Which of the `old` rows to replace, and with how many, to arrive at
/// `new`. Only that part of the list is measured again, so it does not jump.
pub fn changed_rows(old: &[String], new: &[String]) -> Option<(Range<usize>, usize)> {
    if old == new {
        return None;
    }
    let before = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let after = old[before..]
        .iter()
        .rev()
        .zip(new[before..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    Some((before..old.len() - after, new.len() - after - before))
}

/// The settings entry that records that the user toggled a section of the
/// lobby of `root`. Sub-spaces the user is in start open, the others closed,
/// so each has its own entry and joining does not flip what was chosen.
pub fn fold_key(root: &str, space_id: &str, joined: bool) -> String {
    let kind = if joined { "lobby" } else { "lobby-peek" };
    format!("{kind}:{root}:{space_id}")
}

/// Whether a section is open, given the entries the user toggled.
pub fn section_open(toggled: &HashSet<String>, root: &str, space_id: &str, joined: bool) -> bool {
    joined != toggled.contains(&fold_key(root, space_id, joined))
}

/// What the button at the end of a room or sub-space does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildAction {
    Open,
    Join,
    /// Not open, but people may ask for an invite.
    Ask,
    /// Shown, but there is nothing to do without an invite.
    InviteOnly,
}

pub fn child_action(joined: bool, entry: ChildEntry) -> ChildAction {
    match entry {
        _ if joined => ChildAction::Open,
        ChildEntry::Join => ChildAction::Join,
        ChildEntry::Ask => ChildAction::Ask,
        ChildEntry::InviteOnly => ChildAction::InviteOnly,
    }
}

/// "12 Members" under a room's name; nothing while the server counts none.
pub fn members_line(count: u64) -> Option<String> {
    match count {
        0 => None,
        1 => Some(t!("{{count}} Member", count = 1).to_owned()),
        count => Some(crate::explore_model::members_label(count)),
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::RoomAddress;

    fn child(id: &str) -> SpaceChild {
        SpaceChild {
            room_id: id.into(),
            name: id.into(),
            alias: None,
            topic: String::new(),
            avatar_url: None,
            member_count: 0,
            // `!S…` are spaces in these tests.
            is_space: id.starts_with("!S"),
            suggested: false,
            entry: ChildEntry::Join,
            address: RoomAddress {
                target: id.into(),
                via: Vec::new(),
            },
        }
    }

    fn page(ids: &[&str], end_reached: bool) -> Result<SpaceChildren, String> {
        Ok(SpaceChildren {
            children: ids.iter().map(|id| child(id)).collect(),
            end_reached,
        })
    }

    /// Loads everything that is open, from a table of what is in each space.
    fn load(tree: &mut SpaceTree, levels: &[(&str, &[&str])], open: impl Fn(&str) -> bool) {
        loop {
            let requests = tree.load_open(&open);
            if requests.is_empty() {
                break;
            }
            for request in requests {
                let ids = levels
                    .iter()
                    .find(|(id, _)| *id == request.space_id)
                    .map_or(&[][..], |(_, ids)| ids);
                tree.apply(&request, page(ids, true));
            }
        }
    }

    fn loaded(levels: &[(&str, &[&str])], open: impl Fn(&str) -> bool) -> SpaceTree {
        let (mut tree, first) = SpaceTree::new(levels[0].0.into());
        tree.apply(&first, page(levels[0].1, true));
        load(&mut tree, levels, open);
        tree
    }

    /// One line per row: headers as `# space`, `+` when closed.
    fn shown(tree: &SpaceTree, open: impl Fn(&str) -> bool) -> Vec<String> {
        let sections = tree.sections(open);
        lobby_rows(&sections)
            .into_iter()
            .map(|row| match row {
                LobbyRow::Header(index) => {
                    let section = &sections[index];
                    let mark = if section.open { "" } else { " +" };
                    format!("# {}{mark}", section.space_id)
                }
                LobbyRow::Room { section, room } => sections[section].rooms[room].room_id.clone(),
                LobbyRow::Tail(index) => match sections[index].tail.unwrap() {
                    Tail::Loading => "loading".into(),
                    Tail::More => "more".into(),
                    Tail::Failed(_) => "failed".into(),
                    Tail::NoRooms => "no rooms".into(),
                },
            })
            .collect()
    }

    fn all(_: &str) -> bool {
        true
    }

    #[test]
    fn the_spaces_own_rooms_come_first_then_one_section_per_sub_space() {
        let tree = loaded(
            &[
                ("!Stop", &["!b", "!Sone", "!a", "!Stwo"]),
                ("!Sone", &["!c"]),
                ("!Stwo", &["!d", "!e"]),
            ],
            all,
        );
        assert_eq!(
            shown(&tree, all),
            [
                "# !Stop", "!b", "!a", "# !Sone", "!c", "# !Stwo", "!d", "!e"
            ]
        );
    }

    #[test]
    fn nested_sub_spaces_follow_the_space_that_lists_them() {
        let tree = loaded(
            &[
                ("!Stop", &["!Sone", "!Stwo"]),
                ("!Sone", &["!a", "!Sdeep"]),
                ("!Sdeep", &["!b"]),
                ("!Stwo", &["!c"]),
            ],
            all,
        );
        let sections = tree.sections(all);
        let parents: Vec<_> = sections
            .iter()
            .map(|section| (section.space_id, section.listed.map(|listed| listed.parent)))
            .collect();
        assert_eq!(
            parents,
            [
                ("!Stop", None),
                ("!Sone", Some("!Stop")),
                ("!Sdeep", Some("!Sone")),
                ("!Stwo", Some("!Stop")),
            ]
        );
        assert_eq!(
            shown(&tree, all),
            [
                "# !Stop", "no rooms", "# !Sone", "!a", "# !Sdeep", "!b", "# !Stwo", "!c"
            ]
        );
    }

    #[test]
    fn a_space_appears_once_even_if_it_is_listed_twice_or_in_itself() {
        let tree = loaded(
            &[
                ("!Stop", &["!Sa", "!Sb"]),
                ("!Sa", &["!Stop", "!Sa", "!Sb"]),
                ("!Sb", &["!x"]),
            ],
            all,
        );
        assert_eq!(
            shown(&tree, all),
            ["# !Stop", "no rooms", "# !Sa", "no rooms", "# !Sb", "!x"]
        );
    }

    #[test]
    fn closed_sections_hide_their_rooms_but_not_their_sub_spaces() {
        let levels: &[(&str, &[&str])] = &[
            ("!Stop", &["!a", "!Sone"]),
            ("!Sone", &["!b", "!Sdeep"]),
            ("!Sdeep", &["!c"]),
        ];
        let tree = loaded(levels, all);
        let open = |id: &str| id != "!Sone";
        assert_eq!(
            shown(&tree, open),
            ["# !Stop", "!a", "# !Sone +", "# !Sdeep", "!c"]
        );
    }

    #[test]
    fn closed_sections_are_loaded_when_they_are_opened() {
        let levels: &[(&str, &[&str])] = &[("!Stop", &["!Sone"]), ("!Sone", &["!a"])];
        let closed = |id: &str| id != "!Sone";
        let mut tree = loaded(levels, closed);
        assert_eq!(shown(&tree, closed), ["# !Stop", "no rooms", "# !Sone +"]);
        assert_eq!(
            shown(&tree, all),
            ["# !Stop", "no rooms", "# !Sone", "loading"]
        );
        let requests = tree.load_open(all);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].space_id, "!Sone");
        // Not twice.
        assert!(tree.load_open(all).is_empty());
        tree.apply(&requests[0], page(&["!a"], true));
        assert_eq!(shown(&tree, all), ["# !Stop", "no rooms", "# !Sone", "!a"]);
    }

    #[test]
    fn pages_add_up() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        assert_eq!(shown(&tree, all), ["# !Stop", "loading"]);
        assert!(first.restart);
        tree.apply(&first, page(&["!a"], false));
        assert_eq!(shown(&tree, all), ["# !Stop", "!a", "more"]);
        let next = tree.load_more("!Stop").unwrap();
        assert!(!next.restart);
        // Not twice.
        assert_eq!(tree.load_more("!Stop"), None);
        tree.apply(&next, page(&["!a", "!b"], true));
        assert_eq!(shown(&tree, all), ["# !Stop", "!a", "!b"]);
        assert_eq!(tree.load_more("!Stop"), None);
    }

    #[test]
    fn a_failed_page_can_be_retried() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        tree.apply(&first, Err("offline".into()));
        assert_eq!(shown(&tree, all), ["# !Stop", "failed"]);
        // Nothing arrived yet, so from the start.
        let again = tree.load_more("!Stop").unwrap();
        assert!(again.restart);
        tree.apply(&again, page(&["!a"], false));
        let next = tree.load_more("!Stop").unwrap();
        tree.apply(&next, Err("offline".into()));
        assert_eq!(shown(&tree, all), ["# !Stop", "!a", "failed"]);
        // What arrived stays; only the failed page is asked for.
        assert!(!tree.load_more("!Stop").unwrap().restart);
    }

    #[test]
    fn a_reload_drops_late_answers() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        let second = tree.reload("!Stop").unwrap();
        assert!(!tree.apply(&first, page(&["!stale"], true)));
        assert!(tree.apply(&second, page(&["!fresh"], true)));
        assert_eq!(shown(&tree, all), ["# !Stop", "!fresh"]);
        assert_eq!(tree.reload("!Sunknown"), None);
    }

    #[test]
    fn a_refresh_replaces_the_level_without_emptying_it() {
        let mut tree = loaded(&[("!Stop", &["!a", "!b"])], all);
        let request = tree.refresh("!Stop").unwrap();
        assert!(request.restart);
        assert_eq!(shown(&tree, all), ["# !Stop", "!a", "!b"]);
        tree.apply(&request, page(&["!b", "!c"], true));
        assert_eq!(shown(&tree, all), ["# !Stop", "!b", "!c"]);
        // A failed one changes nothing.
        let request = tree.refresh("!Stop").unwrap();
        tree.apply(&request, Err("offline".into()));
        assert_eq!(shown(&tree, all), ["# !Stop", "!b", "!c"]);
        assert_eq!(tree.refresh("!Sunknown"), None);
    }

    #[test]
    fn children_can_be_changed_ahead_of_the_server() {
        let mut tree = loaded(&[("!Stop", &["!a", "!b"])], all);
        tree.set_suggested("!Stop", "!b", true);
        tree.remove_child("!Stop", "!a");
        let sections = tree.sections(all);
        assert_eq!(sections[0].rooms.len(), 1);
        assert!(sections[0].rooms[0].suggested);
    }

    #[test]
    fn a_moved_child_is_shown_in_its_new_place() {
        let mut tree = loaded(
            &[("!Stop", &["!a", "!b", "!c", "!Sone"]), ("!Sone", &["!d"])],
            all,
        );
        tree.move_child("!Stop", "!Stop", "!c", Some("!a"));
        tree.move_child("!Stop", "!Sone", "!b", None);
        assert_eq!(
            shown(&tree, all),
            ["# !Stop", "!a", "!c", "# !Sone", "!b", "!d"]
        );
        tree.move_child("!Stop", "!Sone", "!gone", None);
        assert_eq!(shown(&tree, all).len(), 6);
    }

    #[test]
    fn reloading_everything_asks_for_every_loaded_level() {
        let mut tree = loaded(&[("!Stop", &["!Sone"]), ("!Sone", &["!a"])], all);
        let requests = tree.reload_all();
        let ids: Vec<_> = requests.iter().map(|r| r.space_id.as_str()).collect();
        assert_eq!(ids, ["!Sone", "!Stop"]);
    }

    #[test]
    fn only_the_rows_that_changed_are_replaced() {
        let keys =
            |names: &str| -> Vec<String> { names.split_whitespace().map(str::to_owned).collect() };
        assert_eq!(changed_rows(&keys("a b c"), &keys("a b c")), None);
        // Rooms arrive in the middle.
        assert_eq!(
            changed_rows(&keys("a load c"), &keys("a x y c")),
            Some((1..2, 2))
        );
        // A section closes.
        assert_eq!(
            changed_rows(&keys("a x y c"), &keys("a c")),
            Some((1..3, 0))
        );
        assert_eq!(changed_rows(&[], &keys("a b")), Some((0..0, 2)));
        // Repeats must not count twice.
        assert_eq!(changed_rows(&keys("a a"), &keys("a a a")), Some((2..2, 1)));
    }

    #[test]
    fn joined_sections_start_open_and_others_closed() {
        let mut toggled = HashSet::new();
        assert!(section_open(&toggled, "!r", "!s", true));
        assert!(!section_open(&toggled, "!r", "!s", false));
        toggled.insert(fold_key("!r", "!s", true));
        assert!(!section_open(&toggled, "!r", "!s", true));
        // Looking into a space one is not in is remembered separately.
        assert!(!section_open(&toggled, "!r", "!s", false));
        toggled.insert(fold_key("!r", "!s", false));
        assert!(section_open(&toggled, "!r", "!s", false));
        // Each lobby remembers its own.
        assert!(section_open(&toggled, "!other", "!s", true));
    }

    #[test]
    fn the_button_depends_on_membership_and_join_rule() {
        assert_eq!(
            child_action(true, ChildEntry::InviteOnly),
            ChildAction::Open
        );
        assert_eq!(child_action(false, ChildEntry::Join), ChildAction::Join);
        assert_eq!(child_action(false, ChildEntry::Ask), ChildAction::Ask);
        assert_eq!(
            child_action(false, ChildEntry::InviteOnly),
            ChildAction::InviteOnly
        );
    }

    #[test]
    fn member_counts_are_short() {
        assert_eq!(members_line(0), None);
        assert_eq!(members_line(1).as_deref(), Some("1 Member"));
        assert_eq!(members_line(1234).as_deref(), Some("1.2K Members"));
    }
}
