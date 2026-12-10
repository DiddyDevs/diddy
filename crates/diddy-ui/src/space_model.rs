//! The tree the space browser shows, as plain data: which levels are loaded
//! and open, and the rows that makes.

use std::collections::{HashMap, HashSet};

use diddy_core::{SpaceChild, SpaceChildren};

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
#[derive(Debug, Default)]
struct Level {
    children: Vec<SpaceChild>,
    status: LevelStatus,
    /// Which load the level waits for; answers to older ones are dropped.
    generation: u64,
}

/// A page to load, and the number to hand it back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelRequest {
    pub space_id: String,
    /// Start again at the first page.
    pub restart: bool,
    pub generation: u64,
}

/// One row of the browser.
#[derive(Debug, PartialEq, Eq)]
pub enum SpaceRow<'a> {
    Child {
        child: &'a SpaceChild,
        /// The space that lists it.
        parent: &'a str,
        depth: usize,
        /// `Some(open)` for a sub-space that can be unfolded.
        expanded: Option<bool>,
    },
    Loading {
        depth: usize,
    },
    More {
        space_id: &'a str,
        depth: usize,
    },
    Failed {
        space_id: &'a str,
        error: &'a str,
        depth: usize,
    },
    /// The space has nothing in it that we may see.
    Empty {
        depth: usize,
    },
}

#[derive(Debug)]
pub struct SpaceTree {
    root: String,
    levels: HashMap<String, Level>,
    /// Sub-spaces the user unfolded.
    expanded: HashSet<String>,
    generation: u64,
}

impl SpaceTree {
    /// A tree of `root`, with the request for its first page.
    pub fn new(root: String) -> (Self, LevelRequest) {
        let mut tree = Self {
            root: root.clone(),
            levels: HashMap::new(),
            expanded: HashSet::new(),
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
        if restart {
            level.children.clear();
        }
        LevelRequest {
            space_id: space_id.to_owned(),
            restart,
            generation: self.generation,
        }
    }

    /// Unfolds or folds a sub-space. Returns what to load when it is opened
    /// for the first time.
    pub fn toggle(&mut self, space_id: &str) -> Option<LevelRequest> {
        if self.expanded.remove(space_id) {
            return None;
        }
        self.expanded.insert(space_id.to_owned());
        (!self.levels.contains_key(space_id)).then(|| self.request(space_id, true))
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
        match result {
            Ok(page) => {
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
            Err(error) => level.status = LevelStatus::Failed(error),
        }
        true
    }

    /// Every row from the top down.
    pub fn rows(&self) -> Vec<SpaceRow<'_>> {
        let mut rows = Vec::new();
        let mut path = HashSet::new();
        self.push_level(&self.root, 0, &mut path, &mut rows);
        rows
    }

    /// Rooms first, then sub-spaces, each in the space's order, as in the
    /// sidebar. `path` holds the spaces above, because servers allow a space to
    /// contain one of them again.
    fn push_level<'a>(
        &'a self,
        space_id: &'a str,
        depth: usize,
        path: &mut HashSet<&'a str>,
        rows: &mut Vec<SpaceRow<'a>>,
    ) {
        let Some(level) = self.levels.get(space_id) else {
            return;
        };
        path.insert(space_id);
        let rooms = level.children.iter().filter(|child| !child.is_space);
        let spaces = level.children.iter().filter(|child| child.is_space);
        for child in rooms.chain(spaces) {
            let id = child.room_id.as_str();
            let expanded =
                (child.is_space && !path.contains(id)).then(|| self.expanded.contains(id));
            rows.push(SpaceRow::Child {
                child,
                parent: space_id,
                depth,
                expanded,
            });
            if expanded == Some(true) {
                self.push_level(id, depth + 1, path, rows);
            }
        }
        match &level.status {
            LevelStatus::Loading => rows.push(SpaceRow::Loading { depth }),
            LevelStatus::More => rows.push(SpaceRow::More { space_id, depth }),
            LevelStatus::Failed(error) => rows.push(SpaceRow::Failed {
                space_id,
                error,
                depth,
            }),
            LevelStatus::Done if level.children.is_empty() => rows.push(SpaceRow::Empty { depth }),
            LevelStatus::Done => {}
        }
        path.remove(space_id);
    }
}

/// The line under a child's name: its address, if the name is not already
/// the address, and how many are in it.
pub fn child_detail(child: &SpaceChild) -> String {
    let members = crate::explore_model::member_count_label(child.member_count);
    match &child.alias {
        Some(alias) if *alias != child.name => format!("{alias} · {members}"),
        _ => members,
    }
}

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
            invite_only: false,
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

    fn shown(tree: &SpaceTree) -> Vec<String> {
        tree.rows()
            .iter()
            .map(|row| match row {
                SpaceRow::Child {
                    child,
                    depth,
                    expanded,
                    ..
                } => {
                    let mark = match expanded {
                        Some(true) => "-",
                        Some(false) => "+",
                        None => "",
                    };
                    format!("{depth}:{}{mark}", child.room_id)
                }
                SpaceRow::Loading { depth } => format!("{depth}:loading"),
                SpaceRow::More { depth, .. } => format!("{depth}:more"),
                SpaceRow::Failed { depth, .. } => format!("{depth}:failed"),
                SpaceRow::Empty { depth } => format!("{depth}:empty"),
            })
            .collect()
    }

    #[test]
    fn rooms_come_before_sub_spaces_in_the_space_order() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        assert_eq!(shown(&tree), ["0:loading"]);
        assert!(first.restart);
        assert!(tree.apply(&first, page(&["!b", "!Ssub", "!a"], true)));
        assert_eq!(shown(&tree), ["0:!b", "0:!a", "0:!Ssub+"]);
    }

    #[test]
    fn unfolding_loads_a_sub_space_once() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        tree.apply(&first, page(&["!Ssub", "!a"], true));
        let sub = tree.toggle("!Ssub").unwrap();
        assert_eq!(sub.space_id, "!Ssub");
        assert_eq!(shown(&tree), ["0:!a", "0:!Ssub-", "1:loading"]);
        tree.apply(&sub, page(&["!c"], true));
        assert_eq!(shown(&tree), ["0:!a", "0:!Ssub-", "1:!c"]);
        assert_eq!(tree.toggle("!Ssub"), None);
        assert_eq!(shown(&tree), ["0:!a", "0:!Ssub+"]);
        assert_eq!(tree.toggle("!Ssub"), None);
        assert_eq!(shown(&tree), ["0:!a", "0:!Ssub-", "1:!c"]);
    }

    #[test]
    fn pages_add_up() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        tree.apply(&first, page(&["!a", "!Ssub"], false));
        assert_eq!(shown(&tree), ["0:!a", "0:!Ssub+", "0:more"]);
        let next = tree.load_more("!Stop").unwrap();
        assert!(!next.restart);
        // Not twice.
        assert_eq!(tree.load_more("!Stop"), None);
        tree.apply(&next, page(&["!a", "!b"], true));
        assert_eq!(shown(&tree), ["0:!a", "0:!b", "0:!Ssub+"]);
        assert_eq!(tree.load_more("!Stop"), None);
    }

    #[test]
    fn a_failed_page_can_be_retried() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        tree.apply(&first, Err("offline".into()));
        assert_eq!(shown(&tree), ["0:failed"]);
        // Nothing arrived yet, so from the start.
        let again = tree.load_more("!Stop").unwrap();
        assert!(again.restart);
        tree.apply(&again, page(&["!a"], false));
        let next = tree.load_more("!Stop").unwrap();
        tree.apply(&next, Err("offline".into()));
        assert_eq!(shown(&tree), ["0:!a", "0:failed"]);
        // What arrived stays; only the failed page is asked for.
        assert!(!tree.load_more("!Stop").unwrap().restart);
    }

    #[test]
    fn a_reload_drops_late_answers() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        let second = tree.reload("!Stop").unwrap();
        assert!(!tree.apply(&first, page(&["!stale"], true)));
        assert!(tree.apply(&second, page(&["!fresh"], true)));
        assert_eq!(shown(&tree), ["0:!fresh"]);
        assert_eq!(tree.reload("!Sunknown"), None);
    }

    #[test]
    fn reloading_everything_keeps_what_is_unfolded() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        tree.apply(&first, page(&["!Ssub"], true));
        let sub = tree.toggle("!Ssub").unwrap();
        tree.apply(&sub, page(&["!c"], true));
        let requests = tree.reload_all();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            let ids: &[&str] = if request.space_id == "!Stop" {
                &["!Ssub"]
            } else {
                &["!d"]
            };
            tree.apply(request, page(ids, true));
        }
        assert_eq!(shown(&tree), ["0:!Ssub-", "1:!d"]);
    }

    #[test]
    fn a_space_inside_itself_is_not_unfolded_again() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        tree.apply(&first, page(&["!Sa"], true));
        let a = tree.toggle("!Sa").unwrap();
        tree.apply(&a, page(&["!Stop", "!Sa"], true));
        // Neither the top nor itself can be unfolded below.
        assert_eq!(shown(&tree), ["0:!Sa-", "1:!Stop", "1:!Sa"]);
    }

    #[test]
    fn empty_spaces_say_so() {
        let (mut tree, first) = SpaceTree::new("!Stop".into());
        tree.apply(&first, page(&[], true));
        assert_eq!(shown(&tree), ["0:empty"]);
    }

    #[test]
    fn detail_names_the_address_once() {
        let mut room = child("!a:x.org");
        room.name = "General".into();
        room.member_count = 1;
        assert_eq!(child_detail(&room), "1 member");
        room.alias = Some("#general:x.org".into());
        room.member_count = 12;
        assert_eq!(child_detail(&room), "#general:x.org · 12 members");
        // Without a name the address already is the title.
        room.name = "#general:x.org".into();
        assert_eq!(child_detail(&room), "12 members");
    }
}
