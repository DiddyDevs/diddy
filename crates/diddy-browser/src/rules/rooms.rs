//! The room list: its order, what is shown of each room and what is new in
//! it. The order and the wording are Diddy's.

use diddy_i18n::t;
use serde_json::Value;

use super::text::one_line;

/// One joined room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Room {
    pub id: String,
    pub name: String,
    pub topic: Option<String>,
    pub members: u64,
    pub direct: bool,
    /// Anyone may join.
    pub public: bool,
    /// The server's ordering stamp; higher is more recent.
    pub recency: Option<u64>,
    pub unread: Unread,
    pub preview: Option<Preview>,
}

/// What is new in a room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unread {
    pub notifications: u64,
    pub highlights: u64,
    /// Marked as unread by hand.
    pub marked: bool,
}

impl Unread {
    pub fn is_empty(&self) -> bool {
        self.notifications == 0 && self.highlights == 0 && !self.marked
    }
}

/// The counts a badge shows, as `diddy_core` picks them: the server cannot
/// read encrypted messages, so there the client's own count is the truth.
pub fn unread(encrypted: bool, server: (u64, u64), client: (u64, u64), marked: bool) -> Unread {
    let (notifications, highlights) = if encrypted {
        client
    } else {
        (server.0.max(client.0), server.1.max(client.1))
    };
    Unread {
        // A mention always notifies, even when a custom rule only highlights.
        notifications: notifications.max(highlights),
        highlights,
        marked,
    }
}

pub fn badge_label(count: u64) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// The unread notifications of all rooms together, for the tab's title.
pub fn unread_total(rooms: &[Room]) -> u64 {
    rooms.iter().map(|room| room.unread.notifications).sum()
}

pub fn window_title(unread: u64) -> String {
    if unread > 0 {
        format!("({unread}) Diddy")
    } else {
        "Diddy".to_owned()
    }
}

/// Most recent activity first, then by name.
pub fn sort(rooms: &mut [Room]) {
    rooms.sort_by(|a, b| {
        b.recency
            .cmp(&a.recency)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn matches(room: &Room, search: &str) -> bool {
    let search = search.trim().to_lowercase();
    search.is_empty() || room.name.to_lowercase().contains(&search)
}

/// The list as shown: rooms first, then direct messages, each in the order of
/// `rooms` and narrowed to what is searched for.
pub fn sections<'a>(rooms: &'a [Room], search: &str) -> (Vec<&'a Room>, Vec<&'a Room>) {
    rooms
        .iter()
        .filter(|room| matches(room, search))
        .partition(|room| !room.direct)
}

/// Where a step through the list goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
    NextUnread,
    PreviousUnread,
}

/// The room a step from `current` opens: in the order shown, around the ends.
pub fn step<'a>(shown: &[&'a Room], current: Option<&str>, step: Step) -> Option<&'a Room> {
    let count = shown.len();
    if count == 0 {
        return None;
    }
    let forward = matches!(step, Step::Next | Step::NextUnread);
    let start = match current.and_then(|id| shown.iter().position(|room| room.id == id)) {
        Some(at) => at,
        // Nothing open: forwards starts at the top, backwards at the bottom.
        None if forward => count - 1,
        None => 0,
    };
    (1..=count)
        .map(|by| {
            let at = if forward {
                start + by
            } else {
                start + count - by
            };
            shown[at % count]
        })
        .find(|room| match step {
            Step::Next | Step::Previous => true,
            Step::NextUnread | Step::PreviousUnread => !room.unread.is_empty(),
        })
        .filter(|room| Some(room.id.as_str()) != current)
}

/// The last message of a room, for its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    pub at_ms: u64,
    pub own: bool,
    /// Who wrote it, where the row has to say.
    pub sender: Option<String>,
    pub failed: bool,
}

impl Preview {
    /// "You: see you there", "Mia: Photo". A direct chat does not repeat the
    /// name its row already shows.
    pub fn line(&self) -> String {
        let text = &self.text;
        if self.failed {
            return t!("Not sent: {{text}}", text = text);
        }
        if self.own {
            return t!("You: {{text}}", text = text);
        }
        match &self.sender {
            Some(name) => format!("{name}: {text}"),
            None => text.clone(),
        }
    }
}

/// The words a row says about an event's JSON. `None` for what is not a
/// message (a state event, a deleted one, a reaction): joining a room is no
/// news to the one who joined.
pub fn preview_text(event: &Value) -> Option<String> {
    if event.get("state_key").is_some() {
        return None;
    }
    let kind = event.get("type")?.as_str()?;
    let mut content = event.get("content")?;
    if content["m.relates_to"]["rel_type"] == "m.replace" && content["m.new_content"].is_object() {
        content = &content["m.new_content"];
    }
    if content.as_object().is_none_or(serde_json::Map::is_empty) {
        return None;
    }
    let body = || {
        content["body"]
            .as_str()
            .map(one_line)
            .filter(|body| !body.is_empty())
    };
    let message = || t!("Message").to_owned();
    Some(match kind {
        "m.room.message" => match content["msgtype"].as_str()? {
            "m.image" => t!("Photo").to_owned(),
            "m.video" => t!("Video").to_owned(),
            "m.audio" => t!("Audio").to_owned(),
            "m.location" => t!("Location").to_owned(),
            "m.file" => body().map_or_else(|| t!("File").to_owned(), |name| format!("📎 {name}")),
            "m.emote" => body().map_or_else(message, |body| format!("* {body}")),
            _ => body().unwrap_or_else(message),
        },
        "m.sticker" => t!("Sticker").to_owned(),
        "m.poll.start" | "org.matrix.msc3381.poll.start" => t!("Poll").to_owned(),
        "m.room.encrypted" => t!("Encrypted message").to_owned(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn room(id: &str, recency: Option<u64>, direct: bool, unread: u64) -> Room {
        Room {
            id: id.into(),
            name: id.to_uppercase(),
            recency,
            direct,
            unread: Unread {
                notifications: unread,
                ..Unread::default()
            },
            ..Room::default()
        }
    }

    fn ids(rooms: &[&Room]) -> Vec<String> {
        rooms.iter().map(|room| room.id.clone()).collect()
    }

    #[test]
    fn recent_rooms_come_first_then_names() {
        let mut rooms = [
            room("b", None, false, 0),
            room("c", Some(2), false, 0),
            room("a", None, false, 0),
            room("d", Some(9), false, 0),
        ];
        sort(&mut rooms);
        assert_eq!(rooms.map(|room| room.id), ["d", "c", "a", "b"]);
    }

    #[test]
    fn sections_split_direct_messages_and_search_narrows_both() {
        let rooms = [
            room("general", None, false, 0),
            room("ava", None, true, 0),
            room("games", None, false, 0),
        ];
        let (group, direct) = sections(&rooms, "");
        assert_eq!(ids(&group), ["general", "games"]);
        assert_eq!(ids(&direct), ["ava"]);
        let (group, direct) = sections(&rooms, " aM ");
        assert_eq!(ids(&group), ["games"]);
        assert!(direct.is_empty());
    }

    #[test]
    fn steps_go_around_and_skip_to_unread() {
        let rooms = [
            room("a", None, false, 0),
            room("b", None, false, 2),
            room("c", None, false, 0),
        ];
        let shown: Vec<&Room> = rooms.iter().collect();
        let to = |current, to| step(&shown, current, to).map(|room| room.id.as_str());
        assert_eq!(to(Some("c"), Step::Next), Some("a"));
        assert_eq!(to(Some("a"), Step::Previous), Some("c"));
        assert_eq!(to(None, Step::Next), Some("a"));
        assert_eq!(to(None, Step::Previous), Some("c"));
        assert_eq!(to(Some("c"), Step::NextUnread), Some("b"));
        assert_eq!(to(Some("b"), Step::NextUnread), None);
        assert_eq!(step(&[], None, Step::Next), None);
    }

    #[test]
    fn encrypted_rooms_count_what_the_client_saw() {
        assert_eq!(unread(true, (9, 3), (1, 0), false).notifications, 1);
        assert_eq!(unread(false, (9, 0), (1, 0), false).notifications, 9);
        // A mention notifies.
        assert_eq!(unread(true, (0, 0), (0, 2), false).notifications, 2);
        assert!(!unread(true, (0, 0), (0, 0), true).is_empty());
        assert_eq!(badge_label(100), "99+");
        assert_eq!(window_title(0), "Diddy");
        assert_eq!(window_title(3), "(3) Diddy");
    }

    #[test]
    fn previews_name_what_is_not_text() {
        let message = |msgtype: &str, body: &str| {
            preview_text(&json!({
                "type": "m.room.message",
                "content": {"msgtype": msgtype, "body": body},
            }))
        };
        assert_eq!(message("m.text", "hi\nthere").as_deref(), Some("hi there"));
        assert_eq!(message("m.image", "cat.png").as_deref(), Some("Photo"));
        assert_eq!(message("m.file", "a.pdf").as_deref(), Some("📎 a.pdf"));
        let edit = json!({"type": "m.room.message", "content": {
            "msgtype": "m.text", "body": "* new",
            "m.relates_to": {"rel_type": "m.replace"},
            "m.new_content": {"msgtype": "m.text", "body": "new"},
        }});
        assert_eq!(preview_text(&edit).as_deref(), Some("new"));
        for silent in [
            json!({"type": "m.room.member", "state_key": "@a:x", "content": {"membership": "join"}}),
            json!({"type": "m.room.message", "content": {}}),
            json!({"type": "m.reaction", "content": {"m.relates_to": {}}}),
        ] {
            assert_eq!(preview_text(&silent), None, "{silent}");
        }
    }

    #[test]
    fn a_row_says_who_wrote() {
        let mut preview = Preview {
            text: "hi".into(),
            at_ms: 0,
            own: false,
            sender: Some("Mia".into()),
            failed: false,
        };
        assert_eq!(preview.line(), "Mia: hi");
        preview.own = true;
        assert_eq!(preview.line(), "You: hi");
        preview.failed = true;
        assert_eq!(preview.line(), "Not sent: hi");
    }
}
