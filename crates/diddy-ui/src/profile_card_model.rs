//! Rules of the profile card that need no GPUI: where it opens, what its
//! chips say and list, and which rooms somebody can be invited to.

use diddy_core::moderation::ModerationAction;
use diddy_core::{MemberStanding, RedactReport, RoomSummary, SpaceSummary};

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

/// How far into the room a click still counts as one on a message's avatar or
/// name.
const NAME_COLUMN: f32 = 240.;
/// Where the avatars of the messages start in the room.
const AVATAR_INSET: f32 = 16.;
/// How much of what it should keep clear the card may still cover, rather than
/// going somewhere else.
const OVERLAP: f32 = 40.;

/// The horizontal span of what a click on a person belongs to, which the card
/// should not cover: the side panel they were clicked in, else the avatar and
/// name column of the message. `content_left` is where the room starts,
/// `panels_left` where the open side panels start.
pub fn kept_span(
    x: f32,
    window_width: f32,
    content_left: f32,
    panels_left: Option<f32>,
) -> Option<(f32, f32)> {
    match panels_left {
        Some(left) if x >= left => Some((left, window_width)),
        _ if x >= content_left && x < content_left + NAME_COLUMN => {
            Some((content_left + AVATAR_INSET, content_left + NAME_COLUMN))
        }
        _ => None,
    }
}

/// Where the card opens for a click at `(x, y)`: its left and top. With a
/// span to keep clear, it goes beside that span, on the left if there is room,
/// so it does not hide the message that was clicked. Otherwise beside the
/// click, on the right if it fits. Running off the bottom is left to the
/// snapping of the popover.
pub fn card_position(
    x: f32,
    y: f32,
    window_width: f32,
    card_width: f32,
    keep: Option<(f32, f32)>,
) -> (f32, f32) {
    let top = (y - CARD_LIFT).max(WINDOW_MARGIN);
    let fits =
        |left: f32| left >= WINDOW_MARGIN && left + card_width + WINDOW_MARGIN <= window_width;
    if let Some((from, to)) = keep {
        let before = from - CARD_GAP - card_width;
        if fits(before) {
            return (before, top);
        }
        // The window's edge, if that covers only a little of the span.
        if WINDOW_MARGIN + card_width <= from + OVERLAP && fits(WINDOW_MARGIN) {
            return (WINDOW_MARGIN, top);
        }
        if fits(to + CARD_GAP) {
            return (to + CARD_GAP, top);
        }
    }
    let after = x + CARD_GAP;
    let before = x - CARD_GAP - card_width;
    let left = if fits(after) {
        after
    } else if fits(before) {
        before
    } else {
        // Neither side has room: as far right as the window allows.
        (window_width - card_width - WINDOW_MARGIN).max(WINDOW_MARGIN)
    };
    (left, top)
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
        None => diddy_i18n::t!("Mutual Rooms").to_owned(),
        Some(1) => diddy_i18n::t!("1 Mutual Room").to_owned(),
        Some(count) => diddy_i18n::t!("{{count}} Mutual Rooms", count = count),
    }
}

/// A row of the mutual rooms menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomEntry {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
}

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
            (diddy_i18n::t!("Spaces"), self.spaces.as_slice()),
            (diddy_i18n::t!("Rooms"), self.rooms.as_slice()),
            (diddy_i18n::t!("Direct Messages"), self.directs.as_slice()),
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

pub fn dark_text_on(red: f32, green: f32, blue: f32) -> bool {
    (red * 299. + green * 587. + blue * 114.) / 1000. * 255. > 150.
}

/// How far back a ban also deletes what the person wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeletePast {
    /// Deleting cannot be undone, so nothing is deleted unless asked for.
    #[default]
    Nothing,
    Hour,
    Day,
    Week,
}

impl DeletePast {
    pub const ALL: [Self; 4] = [Self::Nothing, Self::Hour, Self::Day, Self::Week];

    pub fn label(self) -> String {
        match self {
            Self::Nothing => diddy_i18n::tc!("delete past messages", "None").to_owned(),
            Self::Hour => diddy_i18n::tn!("{{count}} hour", "{{count}} hours", 1),
            Self::Day => diddy_i18n::tn!("{{count}} hour", "{{count}} hours", 24),
            Self::Week => diddy_i18n::tn!("{{count}} day", "{{count}} days", 7),
        }
    }

    /// `None`: nothing is deleted.
    pub fn past_ms(self) -> Option<u64> {
        const HOUR: u64 = 3_600_000;
        match self {
            Self::Nothing => None,
            Self::Hour => Some(HOUR),
            Self::Day => Some(24 * HOUR),
            Self::Week => Some(7 * 24 * HOUR),
        }
    }
}

/// The title of the notice once the messages of a banned person were gone
/// through.
pub fn deletion_title(report: &RedactReport) -> &'static str {
    if report.deleted == 0 && report.failed > 0 {
        diddy_i18n::t!("Could not delete the messages")
    } else {
        diddy_i18n::t!("Messages deleted")
    }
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

    #[test]
    fn a_ban_deletes_nothing_unless_asked_to() {
        assert_eq!(DeletePast::default(), DeletePast::Nothing);
        assert_eq!(
            DeletePast::ALL.map(DeletePast::label),
            ["None", "1 hour", "24 hours", "7 days"]
        );
        assert_eq!(
            DeletePast::ALL.map(DeletePast::past_ms),
            [None, Some(3_600_000), Some(86_400_000), Some(604_800_000)]
        );
    }

    #[test]
    fn the_notice_says_when_nothing_could_be_deleted() {
        let title = |deleted, failed| {
            deletion_title(&RedactReport {
                deleted,
                failed,
                incomplete: false,
            })
        };
        assert_eq!(title(0, 2), "Could not delete the messages");
        assert_eq!(title(3, 2), "Messages deleted");
        assert_eq!(title(0, 0), "Messages deleted");
    }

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
        let at = |x, y, width| card_position(x, y, width, CARD_WIDTH, None);
        assert_eq!(at(100., 200., 1200.), (112., 176.));
        // Too close to the right edge: opens to the left of the click.
        assert_eq!(at(1100., 200., 1200.), (748., 176.));
        // Near the top it keeps the margin.
        assert_eq!(at(100., 10., 1200.).1, WINDOW_MARGIN);
        // A window too narrow for either side.
        assert_eq!(at(200., 100., 400.), (52., 76.));
        assert_eq!(at(10., 100., 300.).0, WINDOW_MARGIN);
    }

    #[test]
    fn a_click_keeps_its_message_or_panel() {
        let kept = |x, panels| kept_span(x, 1200., 340., panels);
        // The avatar and the name of a message.
        assert_eq!(kept(378., None), Some((356., 580.)));
        assert_eq!(kept(460., Some(912.)), Some((356., 580.)));
        // The member drawer and the thread panel.
        assert_eq!(kept(1000., Some(912.)), Some((912., 1200.)));
        // The sidebar and the middle of the room keep nothing.
        assert_eq!(kept(100., None), None);
        assert_eq!(kept(700., Some(912.)), None);
    }

    #[test]
    fn the_card_goes_beside_what_it_keeps_clear() {
        // Over the room list, not over the message: a little of the avatar
        // column may be covered.
        let keep = Some((356., 580.));
        let (left, top) = card_position(460., 400., 1200., CARD_WIDTH, keep);
        assert_eq!((left, top), (WINDOW_MARGIN, 376.));
        assert!(left + CARD_WIDTH <= 356. + OVERLAP);
        // With room enough it stays off the span altogether.
        let (left, _) = card_position(700., 400., 1600., CARD_WIDTH, Some((600., 800.)));
        assert_eq!(left, 600. - CARD_GAP - CARD_WIDTH);
        // Beside a panel on the right.
        let (left, _) = card_position(1000., 100., 1200., CARD_WIDTH, Some((912., 1200.)));
        assert_eq!(left + CARD_WIDTH + CARD_GAP, 912.);
        // No room on the left: after the span.
        let (left, _) = card_position(60., 100., 1200., CARD_WIDTH, Some((56., 280.)));
        assert_eq!(left, 292.);
        // No room anywhere beside it: by the click.
        let (left, _) = card_position(100., 100., 500., CARD_WIDTH, Some((56., 280.)));
        assert_eq!(left, 112.);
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
