//! The room list as rows of a virtual list: only the rows in view are built,
//! so a long list costs no more to draw than a short one. The rows come in
//! the order the sidebar always stacked them; which rooms and categories
//! there are is decided in [`crate::rail`].
//!
//! Kept free of GPUI so the order and the scroll anchoring can be tested.

use diddy_core::RoomSummary;

/// One row of the room list.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// The Inbox's pages.
    Inbox,
    /// Home's Create Room, Join with Address, New Message and Message Search.
    HomeNav,
    /// Lobby and Search above a space's rooms.
    SpaceActions,
    /// "No rooms here."
    Empty,
    /// A foldable category.
    Header(Header),
    /// A room, with the people in its call below it.
    Room { room: RoomSummary, active: bool },
    /// Home's left rooms, with their own header.
    LeftRooms,
}

/// A category header: `category` is what folding it toggles, `gap` sets it
/// 16 px apart from a category above it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub id: String,
    pub label: String,
    pub category: String,
    pub folded: bool,
    pub gap: bool,
}

impl Row {
    /// What identifies the row from one draw to the next, for the list to
    /// keep the heights it measured and the row the user scrolled to.
    pub fn key(&self) -> String {
        match self {
            Row::Inbox => "inbox".into(),
            Row::HomeNav => "home-nav".into(),
            Row::SpaceActions => "space-actions".into(),
            Row::Empty => "empty".into(),
            Row::Header(header) => format!("header:{}:{}:{}", header.id, header.folded, header.gap),
            Row::Room { room, .. } => format!("room:{}", room.id),
            Row::LeftRooms => "left-rooms".into(),
        }
    }
}

/// A category with its rooms, in list order.
pub struct Section {
    pub header: Header,
    pub rooms: Vec<RoomSummary>,
}

/// Everything the list shows, top to bottom, as the sidebar stacked it.
#[derive(Default)]
pub struct Parts {
    pub inbox: bool,
    pub home_nav: bool,
    /// Home's Favourites, then the Rooms header (its rooms are `entries`).
    pub favourites: Option<Section>,
    pub rooms_header: Option<Header>,
    pub space_actions: bool,
    pub empty: bool,
    /// The rooms and categories of [`crate::rail::room_list`].
    pub entries: Vec<Entry>,
    /// Home's favourite direct chats, right above its "Direct Messages".
    pub direct_favourites: Option<Section>,
    pub direct: Option<Section>,
    pub space_direct: Option<Section>,
    pub left_rooms: bool,
    /// The room shown as open.
    pub selected: Option<String>,
}

/// A row of [`crate::rail::room_list`], owned.
pub enum Entry {
    Header(Header),
    Room(RoomSummary),
}

/// The rows of `parts`, in order.
pub fn rows(parts: Parts) -> Vec<Row> {
    let selected = parts.selected;
    let room = |room: RoomSummary| {
        let active = selected.as_deref() == Some(room.id.as_str());
        Row::Room { room, active }
    };
    let mut rows = Vec::new();
    let section = |rows: &mut Vec<Row>, section: Option<Section>| {
        if let Some(section) = section {
            rows.push(Row::Header(section.header));
            rows.extend(section.rooms.into_iter().map(room));
        }
    };
    if parts.inbox {
        rows.push(Row::Inbox);
    }
    if parts.home_nav {
        rows.push(Row::HomeNav);
    }
    section(&mut rows, parts.favourites);
    rows.extend(parts.rooms_header.map(Row::Header));
    if parts.space_actions {
        rows.push(Row::SpaceActions);
    }
    if parts.empty {
        rows.push(Row::Empty);
    }
    for entry in parts.entries {
        rows.push(match entry {
            Entry::Header(header) => Row::Header(header),
            Entry::Room(summary) => room(summary),
        });
    }
    section(&mut rows, parts.direct_favourites);
    section(&mut rows, parts.direct);
    section(&mut rows, parts.space_direct);
    if parts.left_rooms {
        rows.push(Row::LeftRooms);
    }
    rows
}

/// Where the row that was at the top of the view, `top`, is in `new`: rows
/// that come or go above it do not move what the user looks at. `None` when
/// it is gone, or when another space or Home was opened (`same_list` false),
/// for the list to keep its pixel offset as the old scrolled column did.
pub fn anchor(old: &[String], new: &[String], top: usize, same_list: bool) -> Option<usize> {
    if !same_list {
        return None;
    }
    let key = old.get(top)?;
    new.iter().position(|candidate| candidate == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(id: &str) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        }
    }

    fn header(id: &str, gap: bool) -> Header {
        Header {
            id: id.into(),
            label: id.into(),
            category: id.into(),
            folded: false,
            gap,
        }
    }

    fn keys(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::key).collect()
    }

    #[test]
    fn home_rows_come_in_the_sidebar_order() {
        let rows = rows(Parts {
            home_nav: true,
            favourites: Some(Section {
                header: header("home-favourites", false),
                rooms: vec![summary("!fav")],
            }),
            rooms_header: Some(header("home-rooms", false)),
            entries: vec![Entry::Room(summary("!a")), Entry::Room(summary("!b"))],
            direct_favourites: Some(Section {
                header: header("home-direct-favourites", true),
                rooms: vec![summary("!fav-dm")],
            }),
            direct: Some(Section {
                header: header("home-direct", true),
                rooms: vec![summary("!dm")],
            }),
            left_rooms: true,
            selected: Some("!b".into()),
            ..Default::default()
        });
        assert_eq!(
            keys(&rows),
            [
                "home-nav",
                "header:home-favourites:false:false",
                "room:!fav",
                "header:home-rooms:false:false",
                "room:!a",
                "room:!b",
                "header:home-direct-favourites:false:true",
                "room:!fav-dm",
                "header:home-direct:false:true",
                "room:!dm",
                "left-rooms",
            ]
        );
        let active: Vec<bool> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Room { active, .. } => Some(*active),
                _ => None,
            })
            .collect();
        assert_eq!(active, [false, false, true, false, false]);
    }

    #[test]
    fn space_rows_put_the_actions_first_and_the_direct_chats_last() {
        let rows = rows(Parts {
            space_actions: true,
            entries: vec![
                Entry::Room(summary("!a")),
                Entry::Header(header("space-sub", true)),
                Entry::Room(summary("!c")),
            ],
            space_direct: Some(Section {
                header: header("space-direct", true),
                rooms: vec![summary("!dm")],
            }),
            ..Default::default()
        });
        assert_eq!(
            keys(&rows),
            [
                "space-actions",
                "room:!a",
                "header:space-sub:false:true",
                "room:!c",
                "header:space-direct:false:true",
                "room:!dm",
            ]
        );
    }

    #[test]
    fn an_empty_list_says_so_below_its_actions() {
        let rows = rows(Parts {
            space_actions: true,
            empty: true,
            ..Default::default()
        });
        assert_eq!(keys(&rows), ["space-actions", "empty"]);
        let inbox = super::rows(Parts {
            inbox: true,
            ..Default::default()
        });
        assert_eq!(keys(&inbox), ["inbox"]);
    }

    #[test]
    fn the_row_at_the_top_stays_in_view_when_rows_above_it_change() {
        let old: Vec<String> = ["home-nav", "room:!a", "room:!b", "room:!c"]
            .map(String::from)
            .to_vec();
        // A room above it left.
        let new: Vec<String> = ["home-nav", "room:!b", "room:!c"]
            .map(String::from)
            .to_vec();
        assert_eq!(anchor(&old, &new, 2, true), Some(1));
        // One arrived above it.
        let new: Vec<String> = ["home-nav", "room:!0", "room:!a", "room:!b", "room:!c"]
            .map(String::from)
            .to_vec();
        assert_eq!(anchor(&old, &new, 2, true), Some(3));
        // It is gone itself, or the list was empty.
        assert_eq!(anchor(&old, &new[..2], 2, true), None);
        assert_eq!(anchor(&old, &new, 2, false), None);
        assert_eq!(anchor(&[], &new, 0, true), None);
    }
}
