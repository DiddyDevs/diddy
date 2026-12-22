use std::time::Duration;

use diddy_core::{JoinAll, RoomSummary, SpaceSummary};

use crate::icons::Icon;
use crate::rail::{self, RailSelection};

/// Which menu the header's ⋮ opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListMenu {
    /// Home.
    MarkAsRead,
    /// The space with this ID.
    Space(String),
}

/// The menu of `selection`'s header; `None` hides the ⋮.
pub fn list_menu(selection: &RailSelection) -> Option<ListMenu> {
    match selection {
        RailSelection::Home => Some(ListMenu::MarkAsRead),
        RailSelection::Space(id) => Some(ListMenu::Space(id.clone())),
        RailSelection::Inbox => None,
    }
}

/// Whether the header shows a chevron after its title, as a space's does.
pub fn shows_chevron(selection: &RailSelection) -> bool {
    matches!(selection, RailSelection::Space(_))
}

/// The rooms "Mark as Read" marks: the unread ones the list's badge counts
/// (see [`rail::rooms_of`]), muted ones included. Empty means the entry is
/// greyed out.
pub fn rooms_to_mark_read(
    selection: &RailSelection,
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> Vec<String> {
    rail::rooms_of(selection, rooms, spaces)
        .into_iter()
        .filter(|room| room.unread_notifications > 0 || room.unread_highlights > 0)
        .map(|room| room.id.clone())
        .collect()
}

/// An entry of a space's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceEntry {
    MarkAsRead,
    JoinAll,
    AutoJoin,
    Invite,
    CopyLink,
    Settings,
    /// Only on the rail tile of a sub-space pinned to the rail.
    Unpin,
    /// Only with the developer tools on.
    EventTimeline,
    Leave,
}

impl SpaceEntry {
    pub fn label(self) -> &'static str {
        match self {
            Self::MarkAsRead => diddy_i18n::t!("Mark as Read"),
            Self::JoinAll => diddy_i18n::t!("Join All Rooms"),
            Self::AutoJoin => diddy_i18n::t!("Auto-Join Rooms"),
            Self::Invite => diddy_i18n::t!("Invite"),
            Self::CopyLink => diddy_i18n::t!("Copy Link"),
            Self::Settings => diddy_i18n::t!("Space Settings"),
            Self::Unpin => diddy_i18n::t!("Unpin"),
            Self::EventTimeline => diddy_i18n::t!("Event Timeline"),
            Self::Leave => diddy_i18n::t!("Leave Space"),
        }
    }

    /// The icon at the end of the row. "Auto-Join Rooms" has none; it shows
    /// a check mark while it is on.
    pub fn icon(self) -> Option<Icon> {
        match self {
            Self::MarkAsRead => Some(Icon::CheckTwice),
            Self::JoinAll => Some(Icon::Plus),
            Self::AutoJoin => None,
            Self::Invite => Some(Icon::UserPlus),
            Self::CopyLink => Some(Icon::Link),
            Self::Settings => Some(Icon::Setting),
            Self::Unpin => Some(Icon::Pin),
            Self::EventTimeline => Some(Icon::Terminal),
            Self::Leave => Some(Icon::ArrowGoLeft),
        }
    }

    /// A click leaves the menu open: these rows show what they did.
    pub fn keeps_menu_open(self) -> bool {
        matches!(self, Self::JoinAll | Self::AutoJoin)
    }
}

/// The groups of a space's menu, in order, split by hairlines.
pub fn space_menu(developer_tools: bool) -> Vec<Vec<SpaceEntry>> {
    use SpaceEntry::*;
    let mut tools = vec![Invite, CopyLink, Settings];
    if developer_tools {
        tools.push(EventTimeline);
    }
    vec![vec![MarkAsRead, JoinAll, AutoJoin], tools, vec![Leave]]
}

/// The menu of the lobby header's ⋮ (`NativeLobbyHeader.tsx`).
pub fn lobby_menu() -> Vec<Vec<SpaceEntry>> {
    use SpaceEntry::*;
    vec![vec![Invite, Settings, JoinAll, AutoJoin], vec![Leave]]
}

/// Where "Join All Rooms" stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum JoinAllState {
    #[default]
    Idle,
    Joining,
    Done(JoinAll),
    /// The space's rooms could not be listed.
    Failed,
}

/// How long the row says what "Join All Rooms" did before it reads "Join
/// All Rooms" again.
pub const JOIN_ALL_RESULT_SHOWN: Duration = Duration::from_secs(4);

/// The text of the "Join All Rooms" row.
pub fn join_all_label(state: &JoinAllState) -> String {
    match state {
        JoinAllState::Idle => SpaceEntry::JoinAll.label().to_owned(),
        JoinAllState::Joining => diddy_i18n::t!("Joining…").to_owned(),
        JoinAllState::Done(JoinAll::AlreadyJoined) => {
            diddy_i18n::t!("Already in all rooms").to_owned()
        }
        JoinAllState::Done(JoinAll::Joined(outcome)) if outcome.failed.is_empty() => {
            diddy_i18n::tn!(
                "Joined {{count}} room",
                "Joined {{count}} rooms",
                outcome.joined.len()
            )
        }
        JoinAllState::Done(JoinAll::Joined(outcome)) => diddy_i18n::t!(
            "Joined {{joined}}, {{failed}} failed",
            joined = outcome.joined.len(),
            failed = outcome.failed.len()
        ),
        JoinAllState::Failed => diddy_i18n::t!("Could not load rooms").to_owned(),
    }
}

/// Spaces whose auto-join was just turned on: in `now` but not in `before`.
pub fn newly_auto_joined<'a>(
    before: &[String],
    now: impl IntoIterator<Item = &'a String>,
) -> Vec<String> {
    now.into_iter()
        .filter(|id| !before.contains(id))
        .cloned()
        .collect()
}

/// Spaces whose auto-join was just turned off: in `before` but not in `now`.
pub fn no_longer_auto_joined(before: &[String], now: &[String]) -> Vec<String> {
    newly_auto_joined(now, before)
}

#[cfg(test)]
mod tests {
    use diddy_core::JoinOutcome;

    use super::*;

    fn room(id: &str, notifications: u64, highlights: u64) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: id.into(),
            unread_notifications: notifications,
            unread_highlights: highlights,
            ..Default::default()
        }
    }

    #[test]
    fn home_only_marks_as_read_and_the_inbox_has_no_menu() {
        assert_eq!(list_menu(&RailSelection::Home), Some(ListMenu::MarkAsRead));
        assert_eq!(
            list_menu(&RailSelection::Space("!s".into())),
            Some(ListMenu::Space("!s".into()))
        );
        assert_eq!(list_menu(&RailSelection::Inbox), None);
        assert!(shows_chevron(&RailSelection::Space("!s".into())));
        assert!(!shows_chevron(&RailSelection::Home));
    }

    #[test]
    fn mark_as_read_takes_the_unread_rooms_of_the_list() {
        let mut dm = room("!dm", 2, 0);
        dm.is_direct = true;
        let rooms = [
            room("!read", 0, 0),
            room("!new", 3, 0),
            room("!ping", 0, 1),
            dm,
        ];
        assert_eq!(
            rooms_to_mark_read(&RailSelection::Home, &rooms, &[]),
            ["!new", "!ping"]
        );
        let space = SpaceSummary {
            id: "!s".into(),
            name: "Space".into(),
            avatar_url: None,
            topic: None,
            parent_ids: Vec::new(),
            children: vec!["!read".into(), "!new".into()],
        };
        assert_eq!(
            rooms_to_mark_read(&RailSelection::Space("!s".into()), &rooms, &[space]),
            ["!new"]
        );
    }

    #[test]
    fn space_menu_has_the_old_entries_in_order() {
        use SpaceEntry::*;
        assert_eq!(
            space_menu(false),
            [
                vec![MarkAsRead, JoinAll, AutoJoin],
                vec![Invite, CopyLink, Settings],
                vec![Leave]
            ]
        );
        assert_eq!(
            space_menu(true)[1],
            [Invite, CopyLink, Settings, EventTimeline]
        );
        let labels: Vec<_> = space_menu(true)
            .concat()
            .iter()
            .map(|e| e.label())
            .collect();
        assert_eq!(
            labels,
            [
                "Mark as Read",
                "Join All Rooms",
                "Auto-Join Rooms",
                "Invite",
                "Copy Link",
                "Space Settings",
                "Event Timeline",
                "Leave Space"
            ]
        );
        assert!(JoinAll.keeps_menu_open() && AutoJoin.keeps_menu_open());
        assert!(!Leave.keeps_menu_open());
    }

    #[test]
    fn the_lobby_menu_has_the_old_entries_in_order() {
        let labels: Vec<_> = lobby_menu()
            .iter()
            .map(|group| group.iter().map(|e| e.label()).collect::<Vec<_>>())
            .collect();
        assert_eq!(
            labels,
            [
                vec![
                    "Invite",
                    "Space Settings",
                    "Join All Rooms",
                    "Auto-Join Rooms"
                ],
                vec!["Leave Space"]
            ]
        );
    }

    #[test]
    fn join_all_says_what_it_did() {
        let done = |joined: usize, failed: usize| {
            JoinAllState::Done(JoinAll::Joined(JoinOutcome {
                joined: vec![String::new(); joined],
                failed: vec![String::new(); failed],
            }))
        };
        assert_eq!(join_all_label(&JoinAllState::Idle), "Join All Rooms");
        assert_eq!(join_all_label(&JoinAllState::Joining), "Joining…");
        assert_eq!(join_all_label(&done(3, 0)), "Joined 3 rooms");
        assert_eq!(join_all_label(&done(2, 1)), "Joined 2, 1 failed");
        assert_eq!(
            join_all_label(&JoinAllState::Done(JoinAll::AlreadyJoined)),
            "Already in all rooms"
        );
        assert_eq!(
            join_all_label(&JoinAllState::Failed),
            "Could not load rooms"
        );
    }

    #[test]
    fn auto_join_runs_for_spaces_just_turned_on() {
        let before = vec!["!a".to_owned()];
        let now = ["!a".to_owned(), "!b".to_owned()];
        assert_eq!(newly_auto_joined(&before, &now), ["!b"]);
        assert!(newly_auto_joined(&now, &before).is_empty());
    }

    #[test]
    fn auto_join_stops_for_spaces_just_turned_off() {
        let before = ["!a".to_owned(), "!b".to_owned()];
        let now = ["!b".to_owned(), "!c".to_owned()];
        assert_eq!(no_longer_auto_joined(&before, &now), ["!a"]);
        assert!(no_longer_auto_joined(&now, &now).is_empty());
    }
}
