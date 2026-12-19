//! The space rail's tiles as the previous client has them: their tooltips,
//! their right-click menus and the "+" popover (`app/pages/client/sidebar/`).
//!
//! Kept free of GPUI so the wording and the rules can be tested.

use std::collections::HashMap;
use std::rc::Rc;

use diddy_core::{RoomSummary, SpaceSummary};

use crate::icons::Icon;
use crate::list_menu::SpaceEntry;
use crate::rail::{SpaceIndex, Unread};

/// The previous client's tooltips (`nav.home.home`,
/// `nav.explore.exploreCommunity`, `nav.create.addSpace`).
pub const HOME_TOOLTIP: &str = "Home";
pub const EXPLORE_TOOLTIP: &str = "Explore Community";
pub const ADD_TOOLTIP: &str = "Add Space";

/// Display data shared by the rail, folder previews and drag ghosts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpaceTile {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    /// The badge: the same sum as [`crate::rail::unread_for`].
    pub unread: Unread,
    /// Its name, or the rooms that make its badge ("Unread in General,
    /// Random", `nav.spaceTabs.unreadIn`), so the badge is not a mystery.
    /// Rooms are named in room list order.
    pub tooltip: String,
}

/// The tile of every space, by space ID. The rooms are indexed once for all
/// of them: the rail draws every tile on each render.
pub fn space_tiles(
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> HashMap<String, Rc<SpaceTile>> {
    if spaces.is_empty() {
        return HashMap::new();
    }
    let index = SpaceIndex::new(rooms, spaces);
    spaces
        .iter()
        .map(|space| {
            let below = index.rooms_below(&space.id);
            let unread: Vec<&str> = below
                .iter()
                .filter(|room| !Unread::of(room).is_empty())
                .map(|room| room.title())
                .collect();
            let tooltip = if unread.is_empty() {
                space.name.clone()
            } else {
                format!("Unread in {}", unread.join(", "))
            };
            let tile = SpaceTile {
                id: space.id.clone(),
                name: space.name.clone(),
                avatar_url: space.avatar_url.clone(),
                unread: Unread::of_listed(&below),
                tooltip,
            };
            (space.id.clone(), Rc::new(tile))
        })
        .collect()
}

/// A closed folder shows up to four avatars, but its badge and tooltip
/// cover every space in the order already resolved by rail_items.
pub fn folder_preview(
    content: &[String],
    tiles: &HashMap<String, Rc<SpaceTile>>,
) -> (Unread, Vec<Rc<SpaceTile>>) {
    const PREVIEW_LIMIT: usize = 4;
    let mut unread = Unread::default();
    let mut preview = Vec::with_capacity(content.len().min(PREVIEW_LIMIT));
    for tile in content.iter().filter_map(|id| tiles.get(id)) {
        unread.notifications = unread
            .notifications
            .saturating_add(tile.unread.notifications);
        unread.highlights = unread.highlights.saturating_add(tile.unread.highlights);
        if preview.len() < PREVIEW_LIMIT {
            preview.push(tile.clone());
        }
    }
    (unread, preview)
}

/// The groups of a space tile's right-click menu, split by hairlines: less
/// than the list header's menu, like the previous client's `SpaceMenu`
/// (`SpaceTabs.tsx`). A sub-space `pinned` to the rail can be unpinned.
pub fn space_tile_menu(pinned: bool) -> Vec<Vec<SpaceEntry>> {
    use SpaceEntry::*;
    let mut first = vec![MarkAsRead];
    if pinned {
        first.push(Unpin);
    }
    vec![first, vec![Invite, CopyLink, Settings]]
}

/// A card of the "+" popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddEntry {
    CreateSpace,
    JoinWithAddress,
}

impl AddEntry {
    /// In the popover's order.
    pub const ALL: [Self; 2] = [Self::CreateSpace, Self::JoinWithAddress];

    /// `nav.create.createSpace` and `nav.create.joinWithAddress`.
    pub fn title(self) -> &'static str {
        match self {
            Self::CreateSpace => "Create Space",
            Self::JoinWithAddress => "Join with Address",
        }
    }

    /// `nav.create.buildASpaceFor` and `nav.create.becomeAPartOf`.
    pub fn description(self) -> &'static str {
        match self {
            Self::CreateSpace => "Build a space for your community.",
            Self::JoinWithAddress => "Become a part of existing community.",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::CreateSpace => Icon::Space,
            Self::JoinWithAddress => Icon::Link,
        }
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::NotificationLevel;

    use super::*;
    use crate::rail::{self, RailSelection};

    fn room(id: &str, name: &str, notifications: u64, highlights: u64) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: name.into(),
            unread_notifications: notifications,
            unread_highlights: highlights,
            ..Default::default()
        }
    }

    fn space(id: &str, name: &str, children: &[&str]) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            name: name.into(),
            avatar_url: None,
            topic: None,
            parent_ids: Vec::new(),
            children: children.iter().map(|id| id.to_string()).collect(),
        }
    }

    #[test]
    fn a_read_space_is_named_by_its_tooltip() {
        let rooms = [room("!a", "General", 0, 0)];
        let spaces = [space("!s", "Friends", &["!a"])];
        assert_eq!(space_tiles(&rooms, &spaces)["!s"].tooltip, "Friends");
    }

    #[test]
    fn an_unread_space_names_its_unread_rooms() {
        let mut muted = room("!m", "Muted", 7, 0);
        muted.notification_level = NotificationLevel::Mute;
        let mut sub = space("!sub", "Sub", &["!c"]);
        sub.parent_ids = vec!["!s".into()];
        let rooms = [
            room("!a", "General", 2, 0),
            room("!b", "Quiet", 0, 0),
            room("!c", "Deep", 0, 1),
            muted,
        ];
        let spaces = [space("!s", "Friends", &["!a", "!b", "!m", "!sub"]), sub];
        // Muted rooms only count their mentions, as on the badge; rooms of
        // sub-spaces count too.
        assert_eq!(
            space_tiles(&rooms, &spaces)["!s"].tooltip,
            "Unread in General, Deep"
        );
    }

    #[test]
    fn a_tile_badge_is_the_space_badge() {
        let mut muted = room("!m", "Muted", 7, 2);
        muted.notification_level = NotificationLevel::Mute;
        let mut sub = space("!sub", "Sub", &["!c", "!s"]);
        sub.parent_ids = vec!["!s".into()];
        let mut direct = room("!d", "Direct", 5, 0);
        direct.is_direct = true;
        let rooms = [
            room("!a", "General", 2, 0),
            room("!c", "Deep", 3, 1),
            muted,
            direct,
        ];
        let spaces = [
            space("!s", "Friends", &["!a", "!m", "!d", "!sub", "!gone"]),
            sub,
            space("!empty", "Empty", &[]),
        ];
        let tiles = space_tiles(&rooms, &spaces);
        assert_eq!(tiles.len(), spaces.len());
        for space in &spaces {
            let selection = RailSelection::Space(space.id.clone());
            assert_eq!(
                tiles[&space.id].unread,
                rail::unread_for(&selection, &rooms, &spaces),
                "{}",
                space.id
            );
        }
        assert_eq!(
            tiles["!s"].unread,
            Unread {
                notifications: 7,
                highlights: 3
            }
        );
        assert!(!tiles.contains_key("!gone"));
    }

    #[test]
    fn folder_counts_spaces_beyond_the_four_preview_avatars() {
        let rooms = [room("!a", "General", 3, 1)];
        let spaces = [
            space("!1", "One", &["!a"]),
            space("!2", "Two", &[]),
            space("!3", "Three", &[]),
            space("!4", "Four", &[]),
            space("!5", "Five", &[]),
        ];
        let tiles = space_tiles(&rooms, &spaces);
        let ids = ["!5", "!gone", "!4", "!3", "!2", "!1"].map(String::from);
        let (unread, preview) = folder_preview(&ids, &tiles);
        assert_eq!(
            unread,
            Unread {
                notifications: 3,
                highlights: 1
            }
        );
        assert_eq!(
            preview
                .iter()
                .map(|tile| tile.id.as_str())
                .collect::<Vec<_>>(),
            ["!5", "!4", "!3", "!2"]
        );
        assert!(Rc::ptr_eq(&preview[0], &tiles["!5"]));
    }

    #[test]
    fn the_tile_menu_is_the_old_one() {
        assert_eq!(
            space_tile_menu(true)[0],
            [SpaceEntry::MarkAsRead, SpaceEntry::Unpin]
        );
        assert_eq!(SpaceEntry::Unpin.label(), "Unpin");
        assert_eq!(
            space_tile_menu(false),
            [
                vec![SpaceEntry::MarkAsRead],
                vec![
                    SpaceEntry::Invite,
                    SpaceEntry::CopyLink,
                    SpaceEntry::Settings
                ],
            ]
        );
        assert_eq!(SpaceEntry::Settings.label(), "Space Settings");
    }

    #[test]
    fn the_add_popover_offers_create_then_join() {
        let titles: Vec<_> = AddEntry::ALL.iter().map(|entry| entry.title()).collect();
        assert_eq!(titles, ["Create Space", "Join with Address"]);
        assert_eq!(
            AddEntry::JoinWithAddress.description(),
            "Become a part of existing community."
        );
    }
}
