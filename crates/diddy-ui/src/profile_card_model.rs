//! Rules of the profile card that need no GPUI: where it opens, what its
//! chips say and list, and which rooms somebody can be invited to.

use diddy_core::moderation::ModerationAction;
use diddy_core::{MemberStanding, RoomSummary, SpaceSummary};

/// Width of the card, as the previous client's popout.
pub const CARD_WIDTH: f32 = 340.;
/// Width of the large profile window.
pub const LARGE_CARD_WIDTH: f32 = 600.;
/// Space between the click and the card.
const CARD_GAP: f32 = 12.;
/// How far above the click the card starts, so its top lines up with the
/// name that was clicked.
const CARD_LIFT: f32 = 24.;
/// Distance the card keeps from the window edges.
pub const WINDOW_MARGIN: f32 = 8.;

/// Where the card opens for a click at `(x, y)`: beside the click, on the
/// right if it fits, else on the left. Returns the top corner on the click's
/// side and whether that is the card's right corner (it opens to the left).
/// Running off the bottom is left to the snapping of the popover.
pub fn card_position(x: f32, y: f32, window_width: f32) -> (f32, f32, bool) {
    let top = (y - CARD_LIFT).max(WINDOW_MARGIN);
    let fits_right = x + CARD_GAP + CARD_WIDTH + WINDOW_MARGIN <= window_width;
    if fits_right {
        (x + CARD_GAP, top, false)
    } else if x - CARD_GAP - CARD_WIDTH >= WINDOW_MARGIN {
        (x - CARD_GAP, top, true)
    } else {
        // Neither side has room: as far right as the window allows.
        let left = (window_width - CARD_WIDTH - WINDOW_MARGIN).max(WINDOW_MARGIN);
        (left, top, false)
    }
}

/// The server part of a Matrix ID.
pub fn server_of(user_id: &str) -> Option<&str> {
    user_id
        .split_once(':')
        .map(|(_, server)| server)
        .filter(|server| !server.is_empty())
}

/// The `matrix.to` link that "Copy User Link" copies.
pub fn user_link(user_id: &str) -> String {
    format!("https://matrix.to/#/{user_id}")
}

/// The website "Open in Browser" opens for a server.
pub fn server_url(server: &str) -> String {
    format!("https://{server}")
}

/// The label of the mutual rooms chip: "Mutual Rooms" while loading.
pub fn mutual_rooms_label(count: Option<usize>) -> String {
    match count {
        None => "Mutual Rooms".to_owned(),
        Some(1) => "1 Mutual Room".to_owned(),
        Some(count) => format!("{count} Mutual Rooms"),
    }
}

/// A row of the mutual rooms menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomEntry {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
}

/// Mutual rooms under the headings of the previous client.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MutualGroups {
    pub spaces: Vec<RoomEntry>,
    pub rooms: Vec<RoomEntry>,
    pub directs: Vec<RoomEntry>,
}

impl MutualGroups {
    /// The non-empty groups with their headings, in menu order.
    pub fn sections(&self) -> Vec<(&'static str, &[RoomEntry])> {
        [
            ("Spaces", self.spaces.as_slice()),
            ("Rooms", self.rooms.as_slice()),
            ("Direct Messages", self.directs.as_slice()),
        ]
        .into_iter()
        .filter(|(_, entries)| !entries.is_empty())
        .collect()
    }
}

fn by_name(entries: &mut [RoomEntry]) {
    entries.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.id.clone()));
}

/// Sorts the mutual `ids` into spaces, rooms and direct chats, each A to Z.
/// IDs the client does not know (not joined yet) are left out.
pub fn group_mutual_rooms(
    ids: &[String],
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
) -> MutualGroups {
    let mut groups = MutualGroups::default();
    for id in ids {
        if let Some(space) = spaces.iter().find(|space| &space.id == id) {
            groups.spaces.push(RoomEntry {
                id: id.clone(),
                name: space.name.clone(),
                avatar_url: space.avatar_url.clone(),
            });
        } else if let Some(room) = rooms.iter().find(|room| &room.id == id) {
            let entry = RoomEntry {
                id: id.clone(),
                name: room.title().to_owned(),
                avatar_url: room.avatar_url.clone(),
            };
            if room.is_direct {
                groups.directs.push(entry);
            } else {
                groups.rooms.push(entry);
            }
        }
    }
    by_name(&mut groups.spaces);
    by_name(&mut groups.rooms);
    by_name(&mut groups.directs);
    groups
}

/// The rooms and spaces of the user that `user_id` can be invited to: not
/// direct chats, and not those they are in already (`mutual`). The room the
/// card was opened in comes first, the rest A to Z.
pub fn invite_candidates(
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
    mutual: &[String],
    current_room: Option<&str>,
) -> Vec<RoomEntry> {
    let mut entries: Vec<RoomEntry> = spaces
        .iter()
        .map(|space| RoomEntry {
            id: space.id.clone(),
            name: space.name.clone(),
            avatar_url: space.avatar_url.clone(),
        })
        .chain(
            rooms
                .iter()
                .filter(|room| !room.is_direct)
                .map(|room| RoomEntry {
                    id: room.id.clone(),
                    name: room.title().to_owned(),
                    avatar_url: room.avatar_url.clone(),
                }),
        )
        .filter(|entry| !mutual.contains(&entry.id))
        .collect();
    by_name(&mut entries);
    if let Some(current) = current_room
        && let Some(ix) = entries.iter().position(|entry| entry.id == current)
    {
        let entry = entries.remove(ix);
        entries.insert(0, entry);
    }
    entries
}

/// Black or white, whichever reads better on a background of the given
/// sRGB colour (the previous client's `readableTextOn`).
pub fn dark_text_on(red: f32, green: f32, blue: f32) -> bool {
    (red * 299. + green * 587. + blue * 114.) / 1000. * 255. > 150.
}

/// What the card waits to see after it changed a member. The server takes
/// the change at once, but the member's standing and power level are read
/// from the local state, which only follows once sync brings the event back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwaitedChange {
    Standing(MemberStanding),
    Power(i64),
}

impl AwaitedChange {
    /// Where `action` leaves the member.
    pub fn after(action: ModerationAction) -> Self {
        Self::Standing(match action {
            ModerationAction::Invite => MemberStanding::Invited,
            ModerationAction::Ban => MemberStanding::Banned,
            ModerationAction::Kick | ModerationAction::Unban | ModerationAction::Disinvite => {
                MemberStanding::Left
            }
        })
    }

    /// Whether a member who stands at `standing` with `power` shows the
    /// change.
    pub fn seen(self, standing: MemberStanding, power: i64) -> bool {
        match self {
            Self::Standing(awaited) => standing == awaited,
            Self::Power(awaited) => power == awaited,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str, name: &str, direct: bool) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: name.into(),
            is_direct: direct,
            ..Default::default()
        }
    }

    fn space(id: &str, name: &str) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            name: name.into(),
            avatar_url: None,
            topic: None,
            parent_ids: Vec::new(),
            children: Vec::new(),
        }
    }

    #[test]
    fn opens_beside_the_click() {
        assert_eq!(card_position(100., 200., 1200.), (112., 176., false));
        // Too close to the right edge: opens to the left of the click.
        assert_eq!(card_position(1100., 200., 1200.), (1088., 176., true));
        // Near the top it keeps the margin.
        assert_eq!(card_position(100., 10., 1200.).1, WINDOW_MARGIN);
        // A window too narrow for either side.
        assert_eq!(card_position(200., 100., 400.), (52., 76., false));
        assert_eq!(card_position(10., 100., 300.).0, WINDOW_MARGIN);
    }

    #[test]
    fn chips() {
        assert_eq!(server_of("@a:example.org"), Some("example.org"));
        assert_eq!(server_of("@a:example.org:8448"), Some("example.org:8448"));
        assert_eq!(server_of("nonsense"), None);
        assert_eq!(user_link("@a:x"), "https://matrix.to/#/@a:x");
        assert_eq!(server_url("x.org"), "https://x.org");
        assert_eq!(mutual_rooms_label(None), "Mutual Rooms");
        assert_eq!(mutual_rooms_label(Some(1)), "1 Mutual Room");
        assert_eq!(mutual_rooms_label(Some(0)), "0 Mutual Rooms");
        assert_eq!(mutual_rooms_label(Some(12)), "12 Mutual Rooms");
    }

    #[test]
    fn groups_mutual_rooms() {
        let rooms = [
            room("!b", "beta", false),
            room("!a", "Alpha", false),
            room("!d", "Bob", true),
        ];
        let spaces = [space("!s", "Space")];
        let ids = ["!s", "!b", "!d", "!a", "!unknown"].map(String::from);
        let groups = group_mutual_rooms(&ids, &rooms, &spaces);
        let names = |entries: &[RoomEntry]| -> Vec<String> {
            entries.iter().map(|e| e.name.clone()).collect()
        };
        assert_eq!(names(&groups.spaces), ["Space"]);
        assert_eq!(names(&groups.rooms), ["Alpha", "beta"]);
        assert_eq!(names(&groups.directs), ["Bob"]);
        let headings: Vec<_> = groups.sections().iter().map(|(h, _)| *h).collect();
        assert_eq!(headings, ["Spaces", "Rooms", "Direct Messages"]);
        assert!(
            group_mutual_rooms(&[], &rooms, &spaces)
                .sections()
                .is_empty()
        );
    }

    #[test]
    fn invite_candidates_skip_dms_and_shared_rooms() {
        let rooms = [
            room("!b", "beta", false),
            room("!a", "Alpha", false),
            room("!c", "Gamma", false),
            room("!d", "Bob", true),
        ];
        let spaces = [space("!s", "Space")];
        let ids = |entries: Vec<RoomEntry>| -> Vec<String> {
            entries.into_iter().map(|e| e.id).collect()
        };
        assert_eq!(
            ids(invite_candidates(&rooms, &spaces, &["!b".into()], None)),
            ["!a", "!c", "!s"]
        );
        assert_eq!(
            ids(invite_candidates(&rooms, &spaces, &[], Some("!c"))),
            ["!c", "!a", "!b", "!s"]
        );
        // The current room is not offered if they are in it.
        assert_eq!(
            ids(invite_candidates(
                &rooms,
                &spaces,
                &["!c".into()],
                Some("!c")
            )),
            ["!a", "!b", "!s"]
        );
    }

    #[test]
    fn readable_text() {
        assert!(dark_text_on(1., 1., 1.));
        assert!(!dark_text_on(0., 0., 0.));
        assert!(!dark_text_on(0.36, 0.37, 0.88));
        assert!(dark_text_on(0.57, 0.81, 0.87));
    }

    #[test]
    fn awaited_change_of_each_action() {
        use MemberStanding::*;
        let cases = [
            (ModerationAction::Invite, Invited),
            (ModerationAction::Disinvite, Left),
            (ModerationAction::Kick, Left),
            (ModerationAction::Ban, Banned),
            (ModerationAction::Unban, Left),
        ];
        for (action, standing) in cases {
            assert_eq!(
                AwaitedChange::after(action),
                AwaitedChange::Standing(standing)
            );
        }
    }

    #[test]
    fn awaited_change_is_seen_only_once_it_shows() {
        use MemberStanding::*;
        let ban = AwaitedChange::after(ModerationAction::Ban);
        assert!(!ban.seen(Joined, 0));
        assert!(ban.seen(Banned, 0));
        let unban = AwaitedChange::after(ModerationAction::Unban);
        assert!(!unban.seen(Banned, 0));
        assert!(unban.seen(Left, 0));
        let moderator = AwaitedChange::Power(50);
        assert!(!moderator.seen(Joined, 0));
        assert!(moderator.seen(Joined, 50));
        assert!(!AwaitedChange::Power(0).seen(Joined, 50));
    }
}
