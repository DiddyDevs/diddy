//! The order of the space rail and its folders, as the previous client keeps
//! it (`SpaceTabs.tsx`, `useSidebarItems.ts`): what the rail shows from the
//! stored order, and how a drag and drop or "Unpin" changes it.
//!
//! Kept free of GPUI so the rules can be tested.

use std::collections::HashSet;

use diddy_core::SpaceSummary;
use diddy_core::space_order::{RailItem, SpaceFolder};
use gpui::{AppContext as _, Context};

use crate::rail::{self, RailSelection};
use crate::state::AppState;

impl AppState {
    /// Reads the stored order of the signed-in account.
    pub(crate) fn load_space_order(&mut self, cx: &mut Context<Self>) {
        let request = self.core().space_order();
        let generation = self.core_generation();
        cx.spawn(async move |this, cx| {
            let items = match request.await {
                Ok(items) => items,
                Err(err) => {
                    tracing::warn!("reading the space order failed: {err:#}");
                    return;
                }
            };
            this.update(cx, |this, cx| {
                if this.core_generation() == generation {
                    this.space_order = items;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows `items` as the rail's order right away and stores them for
    /// every client of the account.
    pub fn save_space_order(&mut self, items: Vec<RailItem>, cx: &mut Context<Self>) {
        self.space_order = items.clone();
        cx.notify();
        let request = self.core().set_space_order(items);
        cx.background_spawn(async move {
            if let Err(err) = request.await {
                tracing::warn!("storing the space order failed: {err:#}");
            }
        })
        .detach();
    }
}

/// The rail's entries: the stored order with only joined spaces, each once,
/// then the top-level spaces it does not mention yet, in their usual order.
/// Folders left empty are not shown.
pub fn rail_items(stored: &[RailItem], spaces: &[SpaceSummary]) -> Vec<RailItem> {
    let joined: HashSet<&str> = spaces.iter().map(|space| space.id.as_str()).collect();
    let mut shown: HashSet<String> = HashSet::new();
    let mut folders: HashSet<&str> = HashSet::new();
    let mut items = Vec::new();
    for item in stored {
        match item {
            RailItem::Space(id) => {
                if joined.contains(id.as_str()) && shown.insert(id.clone()) {
                    items.push(item.clone());
                }
            }
            RailItem::Folder(folder) => {
                if !folders.insert(folder.id.as_str()) {
                    continue;
                }
                let content: Vec<String> = folder
                    .content
                    .iter()
                    .filter(|id| joined.contains(id.as_str()) && shown.insert((*id).clone()))
                    .cloned()
                    .collect();
                if !content.is_empty() {
                    items.push(RailItem::Folder(SpaceFolder {
                        content,
                        ..folder.clone()
                    }));
                }
            }
        }
    }
    items.extend(
        rail::top_level_spaces(spaces)
            .into_iter()
            .filter(|space| !shown.contains(&space.id))
            .map(|space| RailItem::Space(space.id.clone())),
    );
    items
}

/// What is being dragged on the rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dragged {
    /// A space's tile, `folder` the open folder it is shown in.
    Space { id: String, folder: Option<String> },
    /// A closed folder.
    Folder(String),
}

/// Where it can be dropped.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DropTarget {
    /// A space's tile, `folder` the open folder it is shown in.
    Space { id: String, folder: Option<String> },
    /// A closed folder.
    Folder(String),
    /// The top or bottom edge of an open folder: in front of it or after it.
    FolderEdge { folder: String, bottom: bool },
}

impl DropTarget {
    /// Whether dropping onto the middle of it makes a folder or adds to
    /// one: top-level spaces and closed folders.
    pub fn takes_children(&self) -> bool {
        matches!(self, Self::Space { folder: None, .. } | Self::Folder(_))
    }
}

/// Where on a target the pointer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// In front of it: the drop line above the tile.
    Above,
    /// After it: the drop line below the tile.
    Below,
    /// Onto it: the outline around the tile.
    Into,
}

/// The zone at `y` pixels from the top of a `height` pixels tall target,
/// like Atlassian's tree-item hitbox the previous client uses: the top and
/// bottom quarters order, the middle nests. Targets that cannot take
/// children split at the middle; a folder's edges always order.
pub fn zone_at(target: &DropTarget, y: f32, height: f32) -> Zone {
    if let DropTarget::FolderEdge { bottom, .. } = target {
        return if *bottom { Zone::Below } else { Zone::Above };
    }
    let quarter = height / 4.;
    if target.takes_children() {
        if y < quarter {
            Zone::Above
        } else if y > height - quarter {
            Zone::Below
        } else {
            Zone::Into
        }
    } else if y < height / 2. {
        Zone::Above
    } else {
        Zone::Below
    }
}

/// Whether a tile `dragged` can be dropped on `target` at all.
pub fn can_drop(dragged: &Dragged, target: &DropTarget) -> bool {
    match (dragged, target) {
        (
            Dragged::Space { id, folder },
            DropTarget::Space {
                id: on,
                folder: in_folder,
            },
        ) => id != on || folder != in_folder,
        (Dragged::Folder(id), DropTarget::Folder(on)) => id != on,
        _ => true,
    }
}

/// The rail after dropping `dragged` on `target` in `zone`, as the previous
/// client's `onReorder` computes it; `None` when nothing changes. A new
/// folder gets the ID `new_folder_id`.
pub fn apply_drop(
    items: &[RailItem],
    dragged: &Dragged,
    target: &DropTarget,
    zone: Zone,
    new_folder_id: &str,
) -> Option<Vec<RailItem>> {
    if !can_drop(dragged, target) || (zone == Zone::Into && !target.takes_children()) {
        return None;
    }
    let folder_of = |id: &str| {
        items.iter().find_map(|item| match item {
            RailItem::Folder(folder) if folder.id == id => Some(folder.clone()),
            _ => None,
        })
    };
    // The spaces that move, and the entry that moves when it stays top-level.
    let (moving, moving_item) = match dragged {
        Dragged::Space { id, .. } => (vec![id.clone()], RailItem::Space(id.clone())),
        Dragged::Folder(id) => {
            let folder = folder_of(id)?;
            (folder.content.clone(), RailItem::Folder(folder))
        }
    };
    let dragged_folder = match dragged {
        Dragged::Space { folder, .. } => folder.as_deref(),
        Dragged::Folder(id) => Some(id.as_str()),
    };
    let target_folder = match target {
        DropTarget::Space { folder, .. } => folder.as_deref(),
        DropTarget::Folder(id) | DropTarget::FolderEdge { folder: id, .. } => Some(id.as_str()),
    };
    let same_folder = dragged_folder.is_some() && dragged_folder == target_folder;
    let is_dragged = |item: &RailItem| match (item, dragged) {
        (
            RailItem::Space(id),
            Dragged::Space {
                id: moved,
                folder: None,
            },
        ) => id == moved,
        (
            RailItem::Folder(folder),
            Dragged::Space {
                folder: Some(from), ..
            },
        )
        | (RailItem::Folder(folder), Dragged::Folder(from)) => &folder.id == from,
        _ => false,
    };
    let is_target = |item: &RailItem| match (item, target) {
        (
            RailItem::Space(id),
            DropTarget::Space {
                id: on,
                folder: None,
            },
        ) => id == on,
        (RailItem::Folder(folder), _) => Some(folder.id.as_str()) == target_folder,
        _ => false,
    };
    let without = |folder: &SpaceFolder, ids: &[String]| SpaceFolder {
        content: folder
            .content
            .iter()
            .filter(|id| !ids.contains(id))
            .cloned()
            .collect(),
        ..folder.clone()
    };

    let mut next = Vec::with_capacity(items.len() + 1);
    for item in items {
        if !same_folder && is_dragged(item) {
            // A space taken out of a folder leaves the rest of it there.
            if let (
                RailItem::Folder(folder),
                Dragged::Space {
                    folder: Some(_), ..
                },
            ) = (item, dragged)
            {
                let rest = without(folder, &moving);
                if !rest.content.is_empty() {
                    next.push(RailItem::Folder(rest));
                }
            }
            continue;
        }
        if !is_target(item) {
            next.push(item.clone());
            continue;
        }
        if zone == Zone::Into {
            next.push(RailItem::Folder(match item {
                RailItem::Space(id) => SpaceFolder {
                    id: new_folder_id.to_owned(),
                    content: std::iter::once(id.clone()).chain(moving.clone()).collect(),
                    ..SpaceFolder::default()
                },
                RailItem::Folder(folder) => {
                    let mut folder = folder.clone();
                    folder.content.extend(moving.clone());
                    folder
                }
            }));
            continue;
        }
        // Next to a space inside an open folder: into that folder.
        if let (
            RailItem::Folder(folder),
            DropTarget::Space {
                id: on,
                folder: Some(_),
            },
        ) = (item, target)
        {
            let mut folder = without(folder, &moving);
            let at = folder.content.iter().position(|id| id == on)?;
            let at = if zone == Zone::Below { at + 1 } else { at };
            folder.content.splice(at..at, moving.clone());
            next.push(RailItem::Folder(folder));
            continue;
        }
        // In front of or after a top-level entry.
        let kept = match item {
            RailItem::Folder(folder) if same_folder => {
                let rest = without(folder, &moving);
                (!rest.content.is_empty()).then_some(RailItem::Folder(rest))
            }
            _ => Some(item.clone()),
        };
        if zone == Zone::Above {
            next.push(moving_item.clone());
            next.extend(kept);
        } else {
            next.extend(kept);
            next.push(moving_item.clone());
        }
    }
    (next != items).then_some(next)
}

/// The rail without `space_id`, as "Unpin" leaves it; a folder left empty
/// goes too (`sidebarItemWithout`).
pub fn unpin(items: &[RailItem], space_id: &str) -> Vec<RailItem> {
    items
        .iter()
        .filter_map(|item| match item {
            RailItem::Space(id) => (id != space_id).then(|| item.clone()),
            RailItem::Folder(folder) => {
                let content: Vec<String> = folder
                    .content
                    .iter()
                    .filter(|id| *id != space_id)
                    .cloned()
                    .collect();
                (!content.is_empty()).then(|| {
                    RailItem::Folder(SpaceFolder {
                        content,
                        ..folder.clone()
                    })
                })
            }
        })
        .collect()
}

/// Whether the rail has a tile for `space_id`, on its own or in a folder.
pub fn is_pinned(items: &[RailItem], space_id: &str) -> bool {
    items.iter().any(|item| match item {
        RailItem::Space(id) => id == space_id,
        RailItem::Folder(folder) => folder.content.iter().any(|id| id == space_id),
    })
}

/// The rail with `space_id` at its end, as "Pin to Sidebar" leaves it.
pub fn pin(items: &[RailItem], space_id: &str) -> Vec<RailItem> {
    let mut next = unpin(items, space_id);
    next.push(RailItem::Space(space_id.to_owned()));
    next
}

/// Whether a space's tile offers "Unpin": a sub-space someone pinned to
/// the rail. Top-level spaces are always there.
pub fn offers_unpin(space_id: &str, spaces: &[SpaceSummary]) -> bool {
    !rail::top_level_spaces(spaces)
        .iter()
        .any(|space| space.id == space_id)
}

/// A closed folder's tooltip: its name, or the names of its spaces.
pub fn folder_tooltip<'a>(
    folder: &SpaceFolder,
    name_of: impl Fn(&str) -> Option<&'a str>,
) -> String {
    if let Some(name) = folder.name.as_deref().filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    let names: Vec<&str> = folder.content.iter().filter_map(|id| name_of(id)).collect();
    if names.is_empty() {
        "Unnamed".to_owned()
    } else {
        names.join(", ")
    }
}

/// Whether a closed folder shows as selected: one of its spaces is.
pub fn folder_selected(folder: &SpaceFolder, selection: Option<&RailSelection>) -> bool {
    matches!(selection, Some(RailSelection::Space(id)) if folder.content.contains(id))
}

/// The settings key that remembers an open folder (the previous client keeps
/// it in local storage). Folders start closed, so a stored key means open.
pub fn folder_category(folder_id: &str) -> String {
    format!("rail|folder|{folder_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(id: &str, parents: &[&str]) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            name: id.trim_start_matches('!').to_uppercase(),
            avatar_url: None,
            topic: None,
            parent_ids: parents.iter().map(|id| id.to_string()).collect(),
            children: Vec::new(),
        }
    }

    fn s(id: &str) -> RailItem {
        RailItem::Space(id.into())
    }

    fn folder(id: &str, content: &[&str]) -> RailItem {
        RailItem::Folder(SpaceFolder {
            id: id.into(),
            content: content.iter().map(|id| id.to_string()).collect(),
            ..SpaceFolder::default()
        })
    }

    fn top(id: &str) -> Dragged {
        Dragged::Space {
            id: id.into(),
            folder: None,
        }
    }

    fn on(id: &str) -> DropTarget {
        DropTarget::Space {
            id: id.into(),
            folder: None,
        }
    }

    fn drop(items: &[RailItem], dragged: Dragged, target: DropTarget, zone: Zone) -> Vec<RailItem> {
        apply_drop(items, &dragged, &target, zone, "new").expect("the rail changes")
    }

    #[test]
    fn the_stored_order_comes_first_then_new_top_level_spaces() {
        let spaces = [
            space("!a", &[]),
            space("!b", &[]),
            space("!c", &[]),
            space("!sub", &["!a"]),
        ];
        let stored = [
            s("!c"),
            s("!gone"),
            folder("f", &["!gone", "!sub"]),
            s("!c"),
            folder("f", &["!a"]),
            folder("empty", &["!gone"]),
        ];
        // Left spaces, repeats, a repeated folder and empty folders drop
        // out; the pinned sub-space stays.
        assert_eq!(
            rail_items(&stored, &spaces),
            [s("!c"), folder("f", &["!sub"]), s("!a"), s("!b")]
        );
        assert_eq!(rail_items(&[], &spaces), [s("!a"), s("!b"), s("!c")]);
    }

    #[test]
    fn a_space_in_a_folder_is_not_repeated_at_the_end() {
        let spaces = [space("!a", &[]), space("!b", &[])];
        assert_eq!(
            rail_items(&[folder("f", &["!b"])], &spaces),
            [folder("f", &["!b"]), s("!a")]
        );
    }

    #[test]
    fn zones_follow_the_tree_item_hitbox() {
        assert_eq!(zone_at(&on("!a"), 5., 42.), Zone::Above);
        assert_eq!(zone_at(&on("!a"), 21., 42.), Zone::Into);
        assert_eq!(zone_at(&on("!a"), 40., 42.), Zone::Below);
        assert_eq!(
            zone_at(&DropTarget::Folder("f".into()), 21., 42.),
            Zone::Into
        );
        let inside = DropTarget::Space {
            id: "!a".into(),
            folder: Some("f".into()),
        };
        assert_eq!(zone_at(&inside, 16., 34.), Zone::Above);
        assert_eq!(zone_at(&inside, 18., 34.), Zone::Below);
        let edge = DropTarget::FolderEdge {
            folder: "f".into(),
            bottom: true,
        };
        assert_eq!(zone_at(&edge, 0., 8.), Zone::Below);
    }

    #[test]
    fn dragging_reorders_top_level_spaces() {
        let items = [s("!a"), s("!b"), s("!c")];
        assert_eq!(
            drop(&items, top("!c"), on("!a"), Zone::Above),
            [s("!c"), s("!a"), s("!b")]
        );
        assert_eq!(
            drop(&items, top("!a"), on("!c"), Zone::Below),
            [s("!b"), s("!c"), s("!a")]
        );
        // On itself, or to where it already is: nothing to store.
        assert_eq!(
            apply_drop(&items, &top("!a"), &on("!a"), Zone::Below, "new"),
            None
        );
        assert_eq!(
            apply_drop(&items, &top("!a"), &on("!b"), Zone::Above, "new"),
            None
        );
    }

    #[test]
    fn dropping_onto_a_space_makes_a_folder() {
        let items = [s("!a"), s("!b"), s("!c")];
        assert_eq!(
            drop(&items, top("!c"), on("!a"), Zone::Into),
            [folder("new", &["!a", "!c"]), s("!b")]
        );
    }

    #[test]
    fn dropping_onto_a_closed_folder_adds_to_it() {
        let items = [folder("f", &["!a"]), s("!b"), folder("g", &["!c", "!d"])];
        assert_eq!(
            drop(
                &items,
                top("!b"),
                DropTarget::Folder("f".into()),
                Zone::Into
            ),
            [folder("f", &["!a", "!b"]), folder("g", &["!c", "!d"])]
        );
        // A whole folder merges into the other one.
        assert_eq!(
            drop(
                &items,
                Dragged::Folder("g".into()),
                DropTarget::Folder("f".into()),
                Zone::Into
            ),
            [folder("f", &["!a", "!c", "!d"]), s("!b")]
        );
        // Or moves as one.
        assert_eq!(
            drop(&items, Dragged::Folder("g".into()), on("!b"), Zone::Above),
            [folder("f", &["!a"]), folder("g", &["!c", "!d"]), s("!b")]
        );
    }

    #[test]
    fn spaces_move_inside_an_open_folder_and_into_it() {
        let items = [folder("f", &["!a", "!b", "!c"]), s("!d")];
        let in_f = |id: &str| DropTarget::Space {
            id: id.into(),
            folder: Some("f".into()),
        };
        let from_f = |id: &str| Dragged::Space {
            id: id.into(),
            folder: Some("f".into()),
        };
        assert_eq!(
            drop(&items, from_f("!c"), in_f("!a"), Zone::Above),
            [folder("f", &["!c", "!a", "!b"]), s("!d")]
        );
        assert_eq!(
            drop(&items, top("!d"), in_f("!a"), Zone::Below),
            [folder("f", &["!a", "!d", "!b", "!c"])]
        );
        // Nesting inside a folder is not offered.
        assert_eq!(
            apply_drop(&items, &top("!d"), &in_f("!a"), Zone::Into, "new"),
            None
        );
    }

    #[test]
    fn spaces_leave_a_folder_by_its_edges_or_onto_the_rail() {
        let items = [s("!x"), folder("f", &["!a", "!b"])];
        let from_f = |id: &str| Dragged::Space {
            id: id.into(),
            folder: Some("f".into()),
        };
        let top_edge = DropTarget::FolderEdge {
            folder: "f".into(),
            bottom: false,
        };
        assert_eq!(
            drop(&items, from_f("!a"), top_edge, Zone::Above),
            [s("!x"), s("!a"), folder("f", &["!b"])]
        );
        assert_eq!(
            drop(&items, from_f("!a"), on("!x"), Zone::Above),
            [s("!a"), s("!x"), folder("f", &["!b"])]
        );
        // The last space out takes the folder with it.
        let single = [s("!x"), folder("f", &["!a"])];
        assert_eq!(
            drop(&single, from_f("!a"), on("!x"), Zone::Into),
            [folder("new", &["!x", "!a"])]
        );
    }

    #[test]
    fn unpin_takes_a_space_off_the_rail_and_empty_folders_with_it() {
        let items = [
            s("!a"),
            folder("f", &["!sub"]),
            folder("g", &["!b", "!sub2"]),
        ];
        assert_eq!(
            unpin(&items, "!sub"),
            [s("!a"), folder("g", &["!b", "!sub2"])]
        );
        assert_eq!(
            unpin(&items, "!sub2"),
            [s("!a"), folder("f", &["!sub"]), folder("g", &["!b"])]
        );
        let spaces = [space("!a", &[]), space("!sub", &["!a"])];
        assert!(offers_unpin("!sub", &spaces));
        assert!(!offers_unpin("!a", &spaces));
    }

    #[test]
    fn a_folder_is_named_by_its_name_or_its_spaces() {
        let spaces = [space("!a", &[]), space("!b", &[])];
        let RailItem::Folder(mut f) = folder("f", &["!a", "!b", "!gone"]) else {
            unreachable!()
        };
        let name_of = |id: &str| {
            spaces
                .iter()
                .find(|space| space.id == id)
                .map(|space| space.name.as_str())
        };
        assert_eq!(folder_tooltip(&f, name_of), "A, B");
        f.name = Some("Games".into());
        assert_eq!(folder_tooltip(&f, name_of), "Games");
        f.name = None;
        f.content.clear();
        assert_eq!(folder_tooltip(&f, name_of), "Unnamed");
    }

    #[test]
    fn a_closed_folder_is_selected_with_one_of_its_spaces() {
        let RailItem::Folder(f) = folder("f", &["!a"]) else {
            unreachable!()
        };
        assert!(folder_selected(
            &f,
            Some(&RailSelection::Space("!a".into()))
        ));
        assert!(!folder_selected(&f, Some(&RailSelection::Home)));
        assert!(!folder_selected(&f, None));
        assert_eq!(folder_category("f"), "rail|folder|f");
    }

    #[test]
    fn pinning_puts_a_space_at_the_end_once() {
        let items = [RailItem::Space("!a".into()), RailItem::Space("!b".into())];
        assert!(is_pinned(&items, "!a"));
        assert!(!is_pinned(&items, "!c"));
        assert_eq!(
            pin(&items, "!a"),
            [RailItem::Space("!b".into()), RailItem::Space("!a".into())]
        );
        assert!(is_pinned(&pin(&items, "!c"), "!c"));
    }
}
