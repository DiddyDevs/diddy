//! Rules of the profile card that need no GPUI: where it opens, what its
//! chips say and list, and which rooms somebody can be invited to.

use std::collections::HashSet;

use diddy_core::moderation::ModerationAction;
use diddy_core::{MemberStanding, RedactReport, RoomSummary, SpaceSummary, VerificationFlow};

use crate::name_search::folded;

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

fn name_key(entry: &RoomEntry) -> (String, String) {
    (entry.name.to_lowercase(), entry.id.clone())
}

fn by_name(entries: &mut [RoomEntry]) {
    entries.sort_by_cached_key(name_key);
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

/// A room or space in the "Invite to Room" dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteRoom {
    pub entry: RoomEntry,
    pub space: bool,
}

/// The rooms and spaces of the user that `user_id` can be invited to: not
/// direct chats, not those they are in already (`mutual`), and only those in
/// `allowed`, if that is known. The room the card was opened in comes first,
/// the rest A to Z.
pub fn invite_candidates(
    rooms: &[RoomSummary],
    spaces: &[SpaceSummary],
    mutual: &[String],
    current_room: Option<&str>,
    allowed: Option<&HashSet<String>>,
) -> Vec<InviteRoom> {
    let mut found: Vec<InviteRoom> = spaces
        .iter()
        .map(|space| InviteRoom {
            entry: RoomEntry {
                id: space.id.clone(),
                name: space.name.clone(),
                avatar_url: space.avatar_url.clone(),
            },
            space: true,
        })
        .chain(
            rooms
                .iter()
                .filter(|room| !room.is_direct)
                .map(|room| InviteRoom {
                    entry: RoomEntry {
                        id: room.id.clone(),
                        name: room.title().to_owned(),
                        avatar_url: room.avatar_url.clone(),
                    },
                    space: false,
                }),
        )
        .filter(|room| {
            !mutual.contains(&room.entry.id)
                && allowed.is_none_or(|allowed| allowed.contains(&room.entry.id))
        })
        .collect();
    found.sort_by_cached_key(|room| name_key(&room.entry));
    if let Some(current) = current_room
        && let Some(ix) = found.iter().position(|room| room.entry.id == current)
    {
        let room = found.remove(ix);
        found.insert(0, room);
    }
    found
}

/// The rooms whose name has what was typed, in their order.
pub fn matching<'a>(rooms: &'a [InviteRoom], typed: &str) -> Vec<&'a InviteRoom> {
    let typed = folded(typed.trim());
    rooms
        .iter()
        .filter(|room| folded(&room.entry.name).contains(&typed))
        .collect()
}

/// The row Enter invites to after typing: the first match. None without text,
/// so that a stray Enter invites nobody.
pub fn first_match(typed: &str, found: usize) -> Option<usize> {
    (!typed.trim().is_empty() && found > 0).then_some(0)
}

/// Where Up (-1) and Down (1) take the highlight of a list of `len` rows.
pub fn step_highlight(highlight: Option<usize>, delta: isize, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match highlight {
        None if delta < 0 => last,
        None => 0,
        Some(at) => at.saturating_add_signed(delta).min(last),
    })
}

/// What the "Invite to Room" dialog waits for before it lists the rooms: what
/// the user may invite to, and the rooms in common, which the card asks the
/// server for. It lists them once: rows that moved under the pointer would get
/// invites to the wrong room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteLoad {
    /// Which opening of the dialog this is: answers for another one are late.
    opening: u64,
    /// The rooms the user may invite to, once read and until they are listed.
    /// `Some(None)`: they could not be read, so all are listed and the server
    /// decides.
    allowed: Option<Option<HashSet<String>>>,
    /// The rooms in common have arrived, or will not.
    mutual_known: bool,
    /// They have been waited for long enough.
    waited: bool,
}

/// The dialog is to list its rooms now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    /// `None`: all of them.
    pub allowed: Option<HashSet<String>>,
}

impl InviteLoad {
    pub fn new(opening: u64, mutual_known: bool) -> Self {
        Self {
            opening,
            allowed: None,
            mutual_known,
            waited: false,
        }
    }

    pub fn opening(&self) -> u64 {
        self.opening
    }

    fn is_for(&self, opening: u64) -> bool {
        opening == self.opening
    }

    /// What the user may invite to was read, or could not be (`None`).
    pub fn permissions(
        &mut self,
        opening: u64,
        allowed: Option<HashSet<String>>,
    ) -> Option<Listing> {
        if !self.is_for(opening) {
            return None;
        }
        self.allowed = Some(allowed);
        self.due()
    }

    pub fn mutual_known(&mut self) -> Option<Listing> {
        self.mutual_known = true;
        self.due()
    }

    /// The time for the rooms in common is up.
    pub fn waited(&mut self, opening: u64) -> Option<Listing> {
        if !self.is_for(opening) {
            return None;
        }
        self.waited = true;
        self.due()
    }

    fn due(&mut self) -> Option<Listing> {
        if !(self.mutual_known || self.waited) {
            return None;
        }
        let allowed = self.allowed.take()?;
        Some(Listing { allowed })
    }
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
mod spec;

/// Whether a verification with `user_id`, somebody else, is still under way.
/// Another request would only be a second one beside it.
pub fn verification_open(flows: &[VerificationFlow], user_id: &str) -> bool {
    flows.iter().any(|flow| {
        !flow.is_self_verification && flow.id.other_user_id == user_id && !flow.stage.is_finished()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unfinished_flow_with_the_person_is_under_way() {
        use diddy_core::{VerificationId, VerificationStage};

        let flow = |user: &str, own: bool, stage| VerificationFlow {
            id: VerificationId {
                flow_id: "flow".into(),
                other_user_id: user.into(),
                generation: 1,
            },
            other_device: None,
            is_self_verification: own,
            for_this_session: false,
            we_started: true,
            stage,
        };
        let bob = "@bob:x.org";
        let open = |flows: &[VerificationFlow]| verification_open(flows, bob);
        assert!(!open(&[]));
        assert!(open(&[flow(bob, false, VerificationStage::Requested)]));
        assert!(!open(&[flow(bob, false, VerificationStage::Done)]));
        assert!(!open(&[flow(
            "@eve:x.org",
            false,
            VerificationStage::Requested
        )]));
        assert!(!open(&[flow(bob, true, VerificationStage::Requested)]));
    }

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

    fn ids<'a>(rooms: impl IntoIterator<Item = &'a InviteRoom>) -> Vec<&'a str> {
        rooms
            .into_iter()
            .map(|room| room.entry.id.as_str())
            .collect()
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
        let found = |mutual: &[&str], current| {
            let mutual: Vec<String> = mutual.iter().map(|id| (*id).to_owned()).collect();
            invite_candidates(&rooms, &spaces, &mutual, current, None)
        };
        assert_eq!(ids(&found(&["!b"], None)), ["!a", "!c", "!s"]);
        assert_eq!(ids(&found(&[], Some("!c"))), ["!c", "!a", "!b", "!s"]);
        // The current room is not offered if they are in it.
        assert_eq!(ids(&found(&["!c"], Some("!c"))), ["!a", "!b", "!s"]);
        let spaces_of: Vec<bool> = found(&[], None).iter().map(|room| room.space).collect();
        assert_eq!(spaces_of, [false, false, false, true]);
    }

    #[test]
    fn invite_candidates_are_only_the_rooms_one_may_invite_to() {
        let rooms = [room("!a", "Alpha", false), room("!b", "Beta", false)];
        let allowed = HashSet::from(["!b".to_owned()]);
        // The current room does not come first if one may not invite there.
        let found = invite_candidates(&rooms, &[], &[], Some("!a"), Some(&allowed));
        assert_eq!(ids(&found), ["!b"]);
    }

    #[test]
    fn rooms_are_found_by_a_part_of_their_name() {
        let rooms = [
            room("!a", "Café Crew", false),
            room("!b", "Garden", false),
            room("!c", "The CAFE", false),
        ];
        let rooms = invite_candidates(&rooms, &[], &[], Some("!c"), None);
        assert_eq!(ids(matching(&rooms, " cafe ")), ["!c", "!a"]);
        assert_eq!(ids(matching(&rooms, "")), ["!c", "!a", "!b"]);
        assert!(matching(&rooms, "zz").is_empty());
    }

    #[test]
    fn enter_invites_nobody_without_a_highlight() {
        assert_eq!(first_match("  ", 3), None);
        assert_eq!(first_match("a", 0), None);
        assert_eq!(first_match("a", 3), Some(0));
        assert_eq!(step_highlight(None, 1, 3), Some(0));
        assert_eq!(step_highlight(None, -1, 3), Some(2));
        assert_eq!(step_highlight(Some(0), -1, 3), Some(0));
        assert_eq!(step_highlight(Some(2), 1, 3), Some(2));
        assert_eq!(step_highlight(Some(0), 1, 3), Some(1));
        assert_eq!(step_highlight(None, 1, 0), None);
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
