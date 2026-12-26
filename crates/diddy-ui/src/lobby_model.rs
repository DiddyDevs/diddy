//! What the lobby offers: the entries of its "Add Room", "Add Space" and
//! per-item menus, and the rooms "Existing Room" lists, as the previous
//! client has them (`NativeLobby.tsx`, `NativeHierarchyItemMenu.tsx`,
//! `NativeAddExistingModal.tsx`).

use crate::name_search::folded;
use std::collections::{HashMap, HashSet};

use diddy_core::{RoomSummary, SpaceMove, SpaceSummary};
use diddy_i18n::t;

/// An entry of the "Add Room" or "Add Space" menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddEntry {
    ChatRoom,
    VoiceRoom,
    ExistingRoom,
    NewSpace,
    ExistingSpace,
}

impl AddEntry {
    pub fn label(self) -> &'static str {
        match self {
            Self::ChatRoom => t!("Chat Room"),
            Self::VoiceRoom => t!("Voice Room"),
            Self::ExistingRoom => t!("Existing Room"),
            Self::NewSpace => t!("New Space"),
            Self::ExistingSpace => t!("Existing Space"),
        }
    }
}

pub const ADD_ROOM: [AddEntry; 3] = [
    AddEntry::ChatRoom,
    AddEntry::VoiceRoom,
    AddEntry::ExistingRoom,
];
pub const ADD_SPACE: [AddEntry; 2] = [AddEntry::NewSpace, AddEntry::ExistingSpace];

/// Which add buttons a section's header has: none without the right to
/// change what the space lists, and "Add Space" only on the lobby's own.
pub fn add_buttons(joined: bool, may_edit: bool, own_section: bool) -> (bool, bool) {
    let rooms = joined && may_edit;
    (rooms, rooms && own_section)
}

/// An entry of the "⋮" menu of a room or sub-space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemEntry {
    Pin,
    Unpin,
    Invite,
    Settings,
    Leave,
    /// "Leave" of a direct chat: takes it off the list without leaving it
    /// (#501).
    CloseDm,
    SetSuggested,
    UnsetSuggested,
    Remove,
}

impl ItemEntry {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pin => t!("Pin to Sidebar"),
            Self::Unpin => t!("Unpin from Sidebar"),
            Self::Invite => t!("Invite"),
            Self::Settings => t!("Settings"),
            Self::Leave => t!("Leave"),
            Self::CloseDm => t!("Close DM"),
            Self::SetSuggested => t!("Set Suggested"),
            Self::UnsetSuggested => t!("Unset Suggested"),
            Self::Remove => t!("Remove"),
        }
    }
}

/// What a menu is about.
#[derive(Clone, Copy, Debug, Default)]
pub struct Item {
    pub joined: bool,
    /// For a sub-space whose tile can be on the rail: whether it is there.
    /// `None` for rooms, and for top-level spaces, which always are.
    pub pinned: Option<bool>,
    pub suggested: bool,
    /// The user may change what the space above lists.
    pub may_edit_parent: bool,
    /// A direct chat the user is in, which is closed instead of left.
    pub is_direct: bool,
}

/// The groups of the menu, split by hairlines. Empty means there is no "⋮".
pub fn item_menu(item: Item) -> Vec<Vec<ItemEntry>> {
    use ItemEntry::*;
    let mut groups = Vec::new();
    if item.joined {
        let mut group = Vec::new();
        match item.pinned {
            Some(true) => group.push(Unpin),
            Some(false) => group.push(Pin),
            None => {}
        }
        let leave = if item.is_direct { CloseDm } else { Leave };
        group.extend([Invite, Settings, leave]);
        groups.push(group);
    }
    if item.may_edit_parent {
        let suggest = if item.suggested {
            UnsetSuggested
        } else {
            SetSuggested
        };
        groups.push(vec![suggest, Remove]);
    }
    groups
}

/// A room or space that "Existing" offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
}

/// What can be added to `parent`: the joined rooms (or spaces) it does not
/// list yet whose name contains `query`, by name. A space is never offered
/// to itself or to a space it is above, which would make a circle.
pub fn candidates(
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
    parent: &str,
    want_spaces: bool,
    query: &str,
) -> Vec<Candidate> {
    let listed: HashSet<&str> = spaces
        .iter()
        .find(|space| space.id == parent)
        .map(|space| space.children.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let query = folded(query.trim());
    let wanted = |id: &str, name: &str| {
        id != parent && !listed.contains(id) && folded(name).contains(&query)
    };
    let mut found: Vec<Candidate> = if want_spaces {
        let above = above(spaces, parent);
        spaces
            .iter()
            .filter(|space| wanted(&space.id, &space.name) && !above.contains(space.id.as_str()))
            .map(|space| Candidate {
                id: space.id.clone(),
                name: space.name.clone(),
                avatar_url: space.avatar_url.clone(),
            })
            .collect()
    } else {
        rooms
            .iter()
            .filter(|room| wanted(&room.id, room.title()))
            .map(|room| Candidate {
                id: room.id.clone(),
                name: room.title().to_owned(),
                avatar_url: room.avatar_url.clone(),
            })
            .collect()
    };
    found.sort_by_cached_key(|candidate| (candidate.name.to_lowercase(), candidate.id.clone()));
    found
}

/// The spaces `space_id` is in, directly or further up.
fn above<'a>(spaces: &'a [SpaceSummary], space_id: &str) -> HashSet<&'a str> {
    let by_id: HashMap<&str, &SpaceSummary> = spaces
        .iter()
        .map(|space| (space.id.as_str(), space))
        .collect();
    let mut found = HashSet::new();
    let mut next: Vec<&str> = by_id
        .get(space_id)
        .map(|space| space.parent_ids.iter().map(String::as_str).collect())
        .unwrap_or_default();
    while let Some(id) = next.pop() {
        if let Some(space) = by_id.get(id)
            && found.insert(space.id.as_str())
        {
            next.extend(space.parent_ids.iter().map(String::as_str));
        }
    }
    found
}

/// A room or sub-space being dragged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dragged {
    pub id: String,
    /// The space that lists it.
    pub parent: String,
    pub is_space: bool,
    pub name: String,
}

/// What something can be dropped on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// A room's row in the section of `space`.
    Room { id: String, space: String },
    /// A section's header; `parent` is `None` for the lobby's own.
    Header {
        space: String,
        parent: Option<String>,
    },
}

/// What dropping `dragged` on `target` does, or `None` if it does nothing.
///
/// A room goes after the room it is dropped on, or first in the space whose
/// header it is dropped on, which may be another space. A sub-space only
/// changes its place among its neighbours: after the one it is dropped on,
/// or first when dropped on the header of the space that lists it. Both
/// need the right to change the spaces involved.
pub fn drop_move(
    dragged: &Dragged,
    target: &DropTarget,
    may_edit: impl Fn(&str) -> bool,
) -> Option<SpaceMove> {
    let (to, after) = match target {
        DropTarget::Room { id, space } => {
            if dragged.is_space || *id == dragged.id {
                return None;
            }
            (space.as_str(), Some(id.clone()))
        }
        DropTarget::Header { space, parent } => {
            if !dragged.is_space || *space == dragged.parent {
                (space.as_str(), None)
            } else if parent.as_deref() == Some(&dragged.parent) && *space != dragged.id {
                (dragged.parent.as_str(), Some(space.clone()))
            } else {
                return None;
            }
        }
    };
    if !may_edit(&dragged.parent) || !may_edit(to) {
        return None;
    }
    Some(SpaceMove {
        child_id: dragged.id.clone(),
        from: dragged.parent.clone(),
        to: to.to_owned(),
        after,
    })
}

/// The joined children of each joined space, to notice when they change.
pub fn joined_children(spaces: &[SpaceSummary]) -> HashMap<String, Vec<String>> {
    spaces
        .iter()
        .map(|space| (space.id.clone(), space.children.clone()))
        .collect()
}

/// The spaces whose joined children differ from before, so what the lobby
/// loaded of them is out of date. A space seen for the first time is not.
pub fn changed_spaces(
    before: &HashMap<String, Vec<String>>,
    now: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut changed: Vec<String> = now
        .iter()
        .filter(|(id, children)| before.get(*id).is_some_and(|old| old != *children))
        .map(|(id, _)| id.clone())
        .collect();
    changed.sort();
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(item: Item) -> Vec<Vec<&'static str>> {
        item_menu(item)
            .iter()
            .map(|group| group.iter().map(|entry| entry.label()).collect())
            .collect()
    }

    #[test]
    fn a_joined_room_one_may_edit_has_every_entry() {
        let item = Item {
            joined: true,
            pinned: None,
            suggested: false,
            may_edit_parent: true,
            is_direct: false,
        };
        assert_eq!(
            labels(item),
            [
                vec!["Invite", "Settings", "Leave"],
                vec!["Set Suggested", "Remove"]
            ]
        );
    }

    #[test]
    fn sub_spaces_can_be_pinned_and_suggestions_taken_back() {
        let item = Item {
            joined: true,
            pinned: Some(false),
            suggested: true,
            may_edit_parent: true,
            is_direct: false,
        };
        assert_eq!(
            labels(item),
            [
                vec!["Pin to Sidebar", "Invite", "Settings", "Leave"],
                vec!["Unset Suggested", "Remove"]
            ]
        );
        assert_eq!(
            labels(Item {
                pinned: Some(true),
                ..item
            })[0][0],
            "Unpin from Sidebar"
        );
    }

    #[test]
    fn without_membership_or_rights_there_is_less() {
        let item = Item::default();
        assert!(item_menu(item).is_empty());
        assert_eq!(
            labels(Item {
                may_edit_parent: true,
                ..item
            }),
            [vec!["Set Suggested", "Remove"]]
        );
        assert_eq!(
            labels(Item {
                joined: true,
                ..item
            }),
            [vec!["Invite", "Settings", "Leave"]]
        );
        // A direct chat listed in the space is closed, never left.
        assert_eq!(
            labels(Item {
                joined: true,
                is_direct: true,
                ..item
            }),
            [vec!["Invite", "Settings", "Close DM"]]
        );
    }

    #[test]
    fn add_buttons_need_the_right_and_only_the_own_space_takes_spaces() {
        assert_eq!(add_buttons(true, true, true), (true, true));
        assert_eq!(add_buttons(true, true, false), (true, false));
        assert_eq!(add_buttons(true, false, true), (false, false));
        assert_eq!(add_buttons(false, true, true), (false, false));
        assert_eq!(
            ADD_ROOM.map(AddEntry::label),
            ["Chat Room", "Voice Room", "Existing Room"]
        );
        assert_eq!(
            ADD_SPACE.map(AddEntry::label),
            ["New Space", "Existing Space"]
        );
    }

    fn room(id: &str, name: &str) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        }
    }

    fn space(id: &str, parents: &[&str], children: &[&str]) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            name: id.into(),
            avatar_url: None,
            topic: None,
            parent_ids: parents.iter().map(|id| (*id).to_owned()).collect(),
            children: children.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    fn ids(found: Vec<Candidate>) -> Vec<String> {
        found.into_iter().map(|candidate| candidate.id).collect()
    }

    #[test]
    fn existing_rooms_are_those_not_listed_yet_by_name() {
        let rooms = [
            room("!z", "zoo"),
            room("!a", "Apple"),
            room("!in", "Inside"),
        ];
        let spaces = [space("!s", &[], &["!in"])];
        assert_eq!(
            ids(candidates(&rooms, &spaces, "!s", false, "")),
            ["!a", "!z"]
        );
        assert_eq!(
            ids(candidates(&rooms, &spaces, "!s", false, " APP ")),
            ["!a"]
        );
        assert!(candidates(&rooms, &spaces, "!s", false, "inside").is_empty());
    }

    #[test]
    fn existing_spaces_never_make_a_circle() {
        let spaces = [
            space("!top", &[], &["!mid"]),
            space("!mid", &["!top"], &["!low"]),
            space("!low", &["!mid"], &[]),
            space("!other", &[], &[]),
        ];
        assert_eq!(ids(candidates(&[], &spaces, "!mid", true, "")), ["!other"]);
        // Already listed is not offered, further down is.
        assert_eq!(
            ids(candidates(&[], &spaces, "!top", true, "")),
            ["!low", "!other"]
        );
    }

    fn dragged(id: &str, parent: &str, is_space: bool) -> Dragged {
        Dragged {
            id: id.into(),
            parent: parent.into(),
            is_space,
            name: id.into(),
        }
    }

    fn on_room(id: &str, space: &str) -> DropTarget {
        DropTarget::Room {
            id: id.into(),
            space: space.into(),
        }
    }

    fn on_header(space: &str, parent: Option<&str>) -> DropTarget {
        DropTarget::Header {
            space: space.into(),
            parent: parent.map(str::to_owned),
        }
    }

    fn change(from: &str, to: &str, after: Option<&str>) -> Option<SpaceMove> {
        Some(SpaceMove {
            child_id: "!x".into(),
            from: from.into(),
            to: to.into(),
            after: after.map(str::to_owned),
        })
    }

    fn anywhere(_: &str) -> bool {
        true
    }

    #[test]
    fn rooms_go_after_a_room_or_to_the_top_of_a_section() {
        let room = dragged("!x", "!s", false);
        assert_eq!(
            drop_move(&room, &on_room("!y", "!s"), anywhere),
            change("!s", "!s", Some("!y"))
        );
        assert_eq!(
            drop_move(&room, &on_room("!y", "!t"), anywhere),
            change("!s", "!t", Some("!y"))
        );
        assert_eq!(
            drop_move(&room, &on_header("!t", Some("!s")), anywhere),
            change("!s", "!t", None)
        );
        assert_eq!(drop_move(&room, &on_room("!x", "!s"), anywhere), None);
    }

    #[test]
    fn sub_spaces_only_move_among_their_neighbours() {
        let space = dragged("!x", "!top", true);
        assert_eq!(
            drop_move(&space, &on_header("!b", Some("!top")), anywhere),
            change("!top", "!top", Some("!b"))
        );
        // On the space above: to the front.
        assert_eq!(
            drop_move(&space, &on_header("!top", None), anywhere),
            change("!top", "!top", None)
        );
        for target in [
            on_header("!x", Some("!top")),
            on_header("!deep", Some("!b")),
            on_header("!other", None),
            on_room("!y", "!top"),
        ] {
            assert_eq!(drop_move(&space, &target, anywhere), None, "{target:?}");
        }
    }

    #[test]
    fn dropping_needs_the_right_to_both_spaces() {
        let room = dragged("!x", "!s", false);
        let target = on_room("!y", "!t");
        assert!(drop_move(&room, &target, |id| id != "!s").is_none());
        assert!(drop_move(&room, &target, |id| id != "!t").is_none());
        assert!(drop_move(&room, &target, anywhere).is_some());
    }

    #[test]
    fn only_spaces_whose_children_changed_are_loaded_again() {
        let before = joined_children(&[space("!a", &[], &["!1"]), space("!b", &[], &[])]);
        let now = joined_children(&[
            space("!a", &[], &["!1", "!2"]),
            space("!b", &[], &[]),
            space("!new", &[], &["!3"]),
        ]);
        assert_eq!(changed_spaces(&before, &now), ["!a"]);
        assert!(changed_spaces(&now, &now).is_empty());
    }
}
