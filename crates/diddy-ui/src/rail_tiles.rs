//! The space rail's tiles as the previous client has them: their tooltips,
//! their right-click menus and the "+" popover (`app/pages/client/sidebar/`).
//!
//! Kept free of GPUI so the wording and the rules can be tested.

use diddy_core::{RoomSummary, SpaceSummary};

use crate::icons::Icon;
use crate::list_menu::SpaceEntry;
use crate::rail::{self, RailSelection, Unread};

/// The previous client's tooltips (`nav.home.home`, `nav.inbox.inbox`,
/// `nav.explore.exploreCommunity`, `nav.create.addSpace`).
pub const HOME_TOOLTIP: &str = "Home";
pub const INBOX_TOOLTIP: &str = "Inbox";
pub const EXPLORE_TOOLTIP: &str = "Explore Community";
pub const ADD_TOOLTIP: &str = "Add Space";

/// A space tile's tooltip: its name, or the rooms that make its badge
/// ("Unread in General, Random", `nav.spaceTabs.unreadIn`), so the badge is
/// not a mystery. Rooms are named in room list order.
pub fn space_tooltip(space_id: &str, rooms: &[RoomSummary], spaces: &[SpaceSummary]) -> String {
    let selection = RailSelection::Space(space_id.to_owned());
    let unread: Vec<&str> = rail::rooms_of(&selection, rooms, spaces)
        .into_iter()
        .filter(|room| !Unread::of(room).is_empty())
        .map(RoomSummary::title)
        .collect();
    if unread.is_empty() {
        rail::title(&selection, spaces).to_owned()
    } else {
        format!("Unread in {}", unread.join(", "))
    }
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
        assert_eq!(space_tooltip("!s", &rooms, &spaces), "Friends");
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
            space_tooltip("!s", &rooms, &spaces),
            "Unread in General, Deep"
        );
    }

    #[test]
    fn an_unknown_space_falls_back_to_a_plain_word() {
        assert_eq!(space_tooltip("!gone", &[], &[]), "Space");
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
