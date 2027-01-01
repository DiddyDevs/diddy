//! Pure view-model for the member list: grouping, ordering,
//! filtering and wording, kept free of GPUI so it can be tested.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use diddy_core::membership::CREATOR_POWER;
use diddy_core::moderation::ModerationAction;
use diddy_core::senders::{creator_tag, power_tag};
use diddy_core::{
    MemberSort, MemberSummary, Membership, PowerTag, Presence, RoomMembers, UserPresence,
};

use crate::name_search::folded;
use crate::presence_watch::tells;
use crate::state::Page;

/// Only membership matters for the typing badges. Avoid even building a set
/// for repeated empty and single-person notices.
pub fn changed_typists(current: &HashSet<String>, reported: &[String]) -> Option<HashSet<String>> {
    match reported {
        [] if current.is_empty() => None,
        [id] if current.len() == 1 && current.contains(id) => None,
        _ => {
            let next: HashSet<_> = reported.iter().cloned().collect();
            (&next != current).then_some(next)
        }
    }
}

fn filter_label(filter: Membership) -> &'static str {
    match filter {
        Membership::Joined => diddy_i18n::t!("Joined"),
        Membership::Invited => diddy_i18n::t!("Invited"),
        Membership::Knocked => diddy_i18n::t!("Asked to Join"),
        Membership::Left => diddy_i18n::t!("Left"),
        Membership::Kicked => diddy_i18n::t!("Kicked"),
        Membership::Banned => diddy_i18n::t!("Banned"),
    }
}

/// Tooltip of the filter button.
pub fn filter_title(filter: Membership) -> String {
    diddy_i18n::t!("Show: {{filter}}", filter = filter_label(filter))
}

/// Shown when nobody has the chosen membership.
pub fn no_members_label(filter: Membership) -> String {
    diddy_i18n::t!(
        "Nobody is listed under “{{filter}}”.",
        filter = filter_label(filter)
    )
}

/// What the member list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberQuery<'a> {
    pub filter: Membership,
    pub sort: MemberSort,
    /// The search field; empty for none.
    pub search: &'a str,
    pub own_user_id: Option<&'a str>,
}

/// One row of the member list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberRow {
    /// "Admin — 2", "Bots — 1", "Offline — 7".
    Header { label: String, count: usize },
    Member {
        /// Index into the member list.
        index: usize,
        /// In the "Offline" group: drawn dimmed.
        offline: bool,
    },
}

impl MemberRow {
    pub fn header_text(label: &str, count: usize) -> String {
        diddy_i18n::t!("{{label}} — {{count}}", label = label, count = count)
    }
}

/// What is known about a member being there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Idle and Do Not Disturb still count as online.
    Online,
    Offline,
    /// The server refused to tell, or said nothing beyond "offline", which is
    /// also what it says about everybody when it keeps no presence.
    Untold,
    /// Not asked for, or no answer yet.
    Unknown,
}

pub fn standing(presence: &UserPresence) -> Standing {
    if presence.state != Presence::Invisible {
        Standing::Online
    } else if tells(presence) {
        Standing::Offline
    } else {
        Standing::Untold
    }
}

/// Up to this many joined members the panel asks for everybody's presence and
/// groups those who are offline. In larger rooms it only asks for the members
/// on screen, for their badges.
const GROUPED_MEMBERS: usize = 100;

pub fn groups_offline(joined: usize) -> bool {
    joined <= GROUPED_MEMBERS
}

/// The rows of the member list and how many members they hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemberList {
    pub rows: Vec<MemberRow>,
    /// Members with the chosen membership that match the search.
    pub matched: usize,
}

impl MemberList {
    /// The same people in the same order as one list, for a phone: what somebody is stands in
    /// their row there. Only those who are offline still begin with a title, after the others.
    pub fn in_one(mut self) -> Self {
        let rows = std::mem::take(&mut self.rows);
        let before_offline = |ix: usize| {
            matches!(
                rows.get(ix + 1),
                Some(MemberRow::Member { offline: true, .. })
            )
        };
        self.rows = (rows.iter().enumerate())
            .filter(|(ix, row)| match row {
                MemberRow::Header { .. } => *ix > 0 && before_offline(*ix),
                MemberRow::Member { .. } => true,
            })
            .map(|(_, row)| row.clone())
            .collect();
        self
    }
}

/// What stands in the row of a member whose power level is `power`: nothing for one who is
/// nothing special in the room.
pub fn role_note(power: i64, tags: &BTreeMap<i64, PowerTag>) -> Option<String> {
    let label = member_tag(power, tags).label();
    (label != member_tag(0, tags).label()).then_some(label)
}

/// The group a power level puts a member in: the creators' tag for room
/// creators, else the room's or the default tag of the level.
pub fn member_tag(power: i64, tags: &BTreeMap<i64, PowerTag>) -> PowerTag {
    if power == CREATOR_POWER {
        creator_tag()
    } else {
        power_tag(power, tags)
    }
}

/// Precomputed lowercase name and user-ID keys for a [`RoomMembers`] slice so
/// filtering and alphabetical sorting do not allocate lowercase strings per
/// member on every keystroke.
#[derive(Clone, Debug, Default)]
pub struct MemberSearchIndex {
    keys: Vec<(String, String)>,
}

impl MemberSearchIndex {
    pub fn build(members: &[MemberSummary]) -> Self {
        Self {
            keys: members
                .iter()
                .map(|member| (folded(member.name()), folded(&member.user_id)))
                .collect(),
        }
    }
}

/// How a member list is shown, apart from who is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberView {
    pub filter: Membership,
    pub sort: MemberSort,
    pub search: String,
    /// For a phone, see [`MemberList::in_one`].
    pub one_list: bool,
}

impl MemberView {
    pub fn rows(
        &self,
        list: &RoomMembers,
        index: &MemberSearchIndex,
        own_user_id: Option<&str>,
        standing: impl Fn(&str) -> Standing,
    ) -> MemberList {
        let query = MemberQuery {
            filter: self.filter,
            sort: self.sort,
            search: &self.search,
            own_user_id,
        };
        // Requests to join are drawn in taller rows, which no title fits.
        let requests = self.filter == Membership::Knocked;
        let rows = member_rows_indexed(
            &list.members,
            index,
            &list.power_tags,
            &query,
            |user_id: &str| {
                if requests {
                    Standing::Unknown
                } else {
                    standing(user_id)
                }
            },
        );
        if self.one_list || requests {
            rows.in_one()
        } else {
            rows
        }
    }
}

/// Up to this many members are read into [`ReadMembers`] at once, so that the
/// list is there without a frame in between. More would hold up the frame.
const READ_AT_ONCE: usize = 500;

pub fn reads_at_once(members: usize) -> bool {
    members <= READ_AT_ONCE
}

/// A member list and what the panel shows of it, all of which takes a while to
/// work out in a big room.
#[derive(Debug)]
pub struct ReadMembers {
    pub list: Arc<RoomMembers>,
    pub index: MemberSearchIndex,
    pub joined: usize,
    pub knocked: usize,
    /// The rows in the view it was read for. Not in a small room, where they
    /// also depend on who is online (see [`groups_offline`]).
    pub rows: Option<(MemberView, MemberList)>,
}

impl ReadMembers {
    pub fn new(list: Arc<RoomMembers>, view: MemberView) -> Self {
        let index = MemberSearchIndex::build(&list.members);
        let mut joined = 0;
        let mut knocked = 0;
        for member in &list.members {
            match member.membership {
                Membership::Joined => joined += 1,
                Membership::Knocked => knocked += 1,
                _ => {}
            }
        }
        let rows = (!groups_offline(joined)).then(|| {
            let rows = view.rows(&list, &index, None, |_| Standing::Unknown);
            (view, rows)
        });
        Self {
            list,
            index,
            joined,
            knocked,
            rows,
        }
    }
}

/// Whether one of `rows` is about `user_id`.
pub fn rows_show(rows: &[MemberRow], members: &[MemberSummary], user_id: &str) -> bool {
    rows.iter().any(|row| match row {
        MemberRow::Header { .. } => false,
        MemberRow::Member { index, .. } => members
            .get(*index)
            .is_some_and(|member| member.user_id == user_id),
    })
}

/// The part of `address`, a user ID or the address of a room, that a search
/// for `typed` looks at. Without a `:` nobody means the server, and on a big
/// one its name would match everybody.
pub fn searched_id<'a>(address: &'a str, typed: &str) -> &'a str {
    let id = match address.strip_prefix(['@', '#']) {
        Some(rest) if !typed.starts_with(['@', '#']) => rest,
        _ => address,
    };
    if typed.contains(':') {
        return id;
    }
    id.split_once(':').map_or(id, |(name, _)| name)
}

/// How many people wait for an answer to their request to join, for the line
/// above the list: only for those who may let them in, and not while the list
/// shows them already.
pub fn waiting_requests(knocked: usize, can_invite: bool, filter: Membership) -> Option<usize> {
    (can_invite && filter != Membership::Knocked && knocked > 0).then_some(knocked)
}

/// The Kick and Ban of a member's right-click menu, as far as the user may.
pub fn moderation_actions(
    list: &RoomMembers,
    user_id: &str,
    own_user_id: Option<&str>,
) -> Vec<ModerationAction> {
    list.members
        .iter()
        .find(|member| member.user_id == user_id && own_user_id != Some(user_id))
        .map_or_else(Vec::new, |member| {
            list.moderator
                .menu_actions(member.power_level, member.membership.into())
        })
}

/// The requests to join the user has answered and the list still shows: their
/// buttons wait, so that nobody is answered twice before sync has the answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnockAnswers {
    /// By user ID: the answer, and when the request was made.
    sent: BTreeMap<String, (ModerationAction, Option<u64>)>,
}

impl KnockAnswers {
    /// Whether `answer` to the request `user_id` made at `since` is to be
    /// sent.
    pub fn start(&mut self, user_id: &str, since: Option<u64>, answer: ModerationAction) -> bool {
        if self.sent.contains_key(user_id) {
            return false;
        }
        self.sent.insert(user_id.to_owned(), (answer, since));
        true
    }

    /// The answer could not be given. One to a later request of the same
    /// person is left alone.
    pub fn failed(&mut self, user_id: &str, since: Option<u64>) {
        if self
            .sent
            .get(user_id)
            .is_some_and(|(_, asked)| *asked == since)
        {
            self.sent.remove(user_id);
        }
    }

    /// The answer on its way to `user_id`.
    pub fn running(&self, user_id: &str) -> Option<ModerationAction> {
        self.sent.get(user_id).map(|(answer, _)| *answer)
    }

    /// Forgets the answers to requests a new list no longer has.
    pub fn listed(&mut self, members: &[MemberSummary]) {
        self.sent.retain(|user_id, (_, since)| {
            members
                .iter()
                .any(|member| member.user_id == *user_id && asks(member, *since))
        });
    }
}

/// Whether `member` still waits with the request made at `since`.
fn asks(member: &MemberSummary, since: Option<u64>) -> bool {
    member.membership == Membership::Knocked && member.since == since
}

/// Room settings keeps one index for the lifetime of each loaded roster.
pub struct SettingsMembers {
    room: RoomMembers,
    index: MemberSearchIndex,
}

impl SettingsMembers {
    pub fn new(room: RoomMembers) -> Self {
        let index = MemberSearchIndex::build(&room.members);
        Self { room, index }
    }

    pub fn member(&self, index: usize) -> &MemberSummary {
        &self.room.members[index]
    }

    pub fn rows(&self, query: &MemberQuery<'_>) -> MemberList {
        // Room settings does not group offline members.
        member_rows_indexed(
            &self.room.members,
            &self.index,
            &self.room.power_tags,
            query,
            |_| Standing::Unknown,
        )
    }
}

#[cfg(test)]
pub fn member_rows(
    members: &[MemberSummary],
    tags: &BTreeMap<i64, PowerTag>,
    query: &MemberQuery,
    standing: impl Fn(&str) -> Standing,
) -> MemberList {
    let index = MemberSearchIndex::build(members);
    member_rows_indexed(members, &index, tags, query, standing)
}

pub fn member_rows_indexed(
    members: &[MemberSummary],
    index: &MemberSearchIndex,
    tags: &BTreeMap<i64, PowerTag>,
    query: &MemberQuery,
    standing: impl Fn(&str) -> Standing,
) -> MemberList {
    let needle = folded(query.search.trim());
    let mut shown = Vec::new();
    for (ix, member) in members.iter().enumerate() {
        if member.membership != query.filter {
            continue;
        }
        if !needle.is_empty() {
            let matched = match index.keys.get(ix) {
                Some((name, user_id)) => {
                    name.contains(&needle) || searched_id(user_id, &needle).contains(&needle)
                }
                None => {
                    folded(member.name()).contains(&needle)
                        || searched_id(&folded(&member.user_id), &needle).contains(&needle)
                }
            };
            if !matched {
                continue;
            }
        }
        shown.push(ix);
    }
    shown.sort_by(|&a, &b| {
        let (left, right) = (&members[a], &members[b]);
        let key = |ix: usize| {
            index
                .keys
                .get(ix)
                .map(|(name, _)| name.as_str())
                .unwrap_or("")
        };
        right
            .power_level
            .cmp(&left.power_level)
            .then_with(|| match query.sort {
                MemberSort::AToZ => key(a).cmp(key(b)),
                MemberSort::ZToA => key(b).cmp(key(a)),
                MemberSort::Newest => right.since.cmp(&left.since),
                MemberSort::Oldest => left.since.cmp(&right.since),
            })
            .then_with(|| left.user_id.cmp(&right.user_id))
    });

    let (bots, people): (Vec<usize>, Vec<usize>) =
        shown.iter().copied().partition(|&ix| members[ix].bot);
    let known: Vec<Standing> = people
        .iter()
        .map(|&ix| standing(&members[ix].user_id))
        .collect();
    // Without this the server may keep no presence at all.
    let told = people.iter().zip(&known).any(|(&ix, standing)| {
        matches!(standing, Standing::Online | Standing::Offline)
            && Some(members[ix].user_id.as_str()) != query.own_user_id
    });
    let (mut online, mut offline) = (Vec::new(), Vec::new());
    for (&ix, standing) in people.iter().zip(&known) {
        if told && matches!(standing, Standing::Offline | Standing::Untold) {
            offline.push(ix);
        } else {
            online.push(ix);
        }
    }

    let mut rows = Vec::with_capacity(shown.len() + 8);
    let mut push_group = |label: String, group: &[usize], offline: bool| {
        if group.is_empty() {
            return;
        }
        rows.push(MemberRow::Header {
            label,
            count: group.len(),
        });
        rows.extend(
            group
                .iter()
                .map(|&index| MemberRow::Member { index, offline }),
        );
    };
    for group in online.chunk_by(|&a, &b| members[a].power_level == members[b].power_level) {
        let tag = member_tag(members[group[0]].power_level, tags);
        push_group(tag.label(), group, false);
    }
    push_group(diddy_i18n::t!("Bots").to_owned(), &bots, false);
    push_group(diddy_i18n::t!("Offline").to_owned(), &offline, true);
    MemberList {
        rows,
        matched: shown.len(),
    }
}

/// The presence an avatar in the member list shows: only states in which the
/// member can be reached; offline members have no badge.
pub fn member_badge(presence: Option<Presence>) -> Option<Presence> {
    presence.filter(|presence| *presence != Presence::Invisible)
}

/// The second line of a member's row: their status message, else that they
/// are a bot.
pub fn member_subtitle(status_message: Option<&str>, bot: bool) -> Option<String> {
    status_message
        .and_then(|status| status.lines().map(str::trim).find(|line| !line.is_empty()))
        .map(str::to_owned)
        .or_else(|| bot.then(|| diddy_i18n::t!("Bot").to_owned()))
}

/// The chip in the member search: "No Results", "1 Result", "n Results".
pub fn member_result_label(results: usize) -> String {
    match results {
        0 => diddy_i18n::t!("No Results").to_owned(),
        1 => diddy_i18n::t!("1 Result").to_owned(),
        n => diddy_i18n::t!("{{count}} Results", count = n),
    }
}

pub fn compact_count(count: u64) -> String {
    const UNITS: [(u128, &str); 3] = [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")];
    let wide = u128::from(count);
    for (size, unit) in UNITS {
        if wide >= size {
            // One decimal, rounded, without a trailing ".0".
            let tenths = (wide * 10 + size / 2) / size;
            return if tenths % 10 == 0 {
                format!("{}{unit}", tenths / 10)
            } else {
                format!("{}.{}{unit}", tenths / 10, tenths % 10)
            };
        }
    }
    count.to_string()
}

/// Whether the members are listed beside the room. `asked` is what the user did last in this
/// window, `remembered` what they chose for every room. There is room for one side panel, so a
/// thread takes its place until it is closed. On a phone the list is a screen of its own, which
/// only comes when it is asked for.
pub fn members_shown(asked: bool, remembered: bool, thread_open: bool, phone: bool) -> bool {
    asked || (remembered && !thread_open && !phone)
}

/// Whose members the drawer shows while it is switched on: the space's on
/// its lobby, else the selected room's.
pub fn drawer_room<'a>(
    shown: bool,
    page: Option<&'a Page>,
    selected_room: Option<&'a str>,
) -> Option<&'a str> {
    if !shown {
        return None;
    }
    match page {
        Some(Page::Lobby(space_id)) => Some(space_id),
        _ => selected_room,
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_badges_only_change_when_people_start_or_stop() {
        let a = String::from("a");
        let b = String::from("b");
        let empty = HashSet::new();
        assert_eq!(changed_typists(&empty, &[]), None);
        let one = HashSet::from([a.clone()]);
        let both = HashSet::from([a.clone(), b.clone()]);
        let only_a = std::slice::from_ref(&a);
        assert_eq!(changed_typists(&empty, only_a), Some(one.clone()));
        assert_eq!(changed_typists(&one, only_a), None);
        assert_eq!(
            changed_typists(&one, std::slice::from_ref(&b)),
            Some(HashSet::from([b.clone()]))
        );
        assert_eq!(changed_typists(&both, &[b, a.clone()]), None);
        assert_eq!(changed_typists(&both, &[a.clone(), a]), Some(one.clone()));
        assert_eq!(changed_typists(&one, &[]), Some(empty));
    }

    #[test]
    fn the_members_come_back_when_a_thread_closes() {
        assert!(!members_shown(false, true, true, false));
        assert!(members_shown(false, true, false, false));
        // Asked for while a thread is open: they take its place.
        assert!(members_shown(true, true, true, false));
    }

    #[test]
    fn members_nobody_wants_stay_away() {
        assert!(!members_shown(false, false, false, false));
        // They would cover the room of a phone.
        assert!(!members_shown(false, true, false, true));
        assert!(members_shown(true, false, false, true));
    }

    fn member(name: &str, power: i64, membership: Membership) -> MemberSummary {
        MemberSummary {
            user_id: format!("@{}:example.org", name.to_lowercase()),
            display_name: Some(name.into()),
            avatar_url: None,
            power_level: power,
            membership,
            since: None,
            bot: false,
            reason: None,
        }
    }

    fn names(members: &[MemberSummary], list: &MemberList) -> Vec<String> {
        list.rows
            .iter()
            .map(|row| match row {
                MemberRow::Header { label, count } => MemberRow::header_text(label, *count),
                MemberRow::Member { index, offline } => {
                    let name = members[*index].name();
                    if *offline {
                        format!("({name})")
                    } else {
                        name.to_owned()
                    }
                }
            })
            .collect()
    }

    fn query(search: &str) -> MemberQuery<'_> {
        MemberQuery {
            filter: Membership::Joined,
            sort: MemberSort::AToZ,
            search,
            own_user_id: Some("@alice:example.org"),
        }
    }

    fn members() -> Vec<MemberSummary> {
        vec![
            member("zoe", 0, Membership::Joined),
            member("Ivy", 100, Membership::Invited),
            member("bob", 0, Membership::Joined),
            member("Mod", 50, Membership::Joined),
            member("Alice", 0, Membership::Joined),
            member("Root", 100, Membership::Joined),
            member("Rex", 100, Membership::Joined),
            member("Ann", CREATOR_POWER, Membership::Joined),
        ]
    }

    const UNKNOWN: fn(&str) -> Standing = |_| Standing::Unknown;

    fn no_tags() -> BTreeMap<i64, PowerTag> {
        BTreeMap::new()
    }

    #[test]
    fn requests_to_join_are_counted_for_those_who_can_answer() {
        assert_eq!(waiting_requests(0, true, Membership::Joined), None);
        assert_eq!(waiting_requests(2, true, Membership::Joined), Some(2));
        assert_eq!(waiting_requests(2, true, Membership::Knocked), None);
        assert_eq!(waiting_requests(2, false, Membership::Joined), None);
    }

    #[test]
    fn request_count_follows_the_snapshot_even_during_a_search() {
        let view = MemberView {
            filter: Membership::Joined,
            sort: MemberSort::AToZ,
            search: "Member0001".into(),
            one_list: true,
        };
        let mut list = room(600);
        let members = &mut Arc::make_mut(&mut list).members;
        members.push(member("Kim", 0, Membership::Knocked));
        members.push(member("Lou", 0, Membership::Knocked));
        let before = ReadMembers::new(list.clone(), view.clone());
        assert_eq!((before.joined, before.knocked), (600, 2));
        Arc::make_mut(&mut list).members.pop();
        let after = ReadMembers::new(list, view);
        assert_eq!((after.joined, after.knocked), (600, 1));
    }

    #[test]
    fn a_phone_has_one_list_with_a_title_for_those_who_are_offline() {
        let members = members();
        let all = member_rows(&members, &no_tags(), &query(""), UNKNOWN).in_one();
        assert_eq!(
            names(&members, &all),
            ["Ann", "Rex", "Root", "Mod", "Alice", "bob", "zoe"]
        );
        let away = member_rows(&members, &no_tags(), &query(""), |user_id| {
            if user_id.contains("ann") {
                Standing::Online
            } else {
                Standing::Offline
            }
        });
        let grouped = names(&members, &away);
        let one = names(&members, &away.clone().in_one());
        assert_eq!(one.iter().filter(|row| row.contains('—')).count(), 1);
        assert!(one.iter().any(|row| row.starts_with("Offline")));
        // Nobody is lost and nobody moves.
        let people = |rows: &[String]| -> Vec<String> {
            rows.iter()
                .filter(|row| !row.contains('—'))
                .cloned()
                .collect()
        };
        assert_eq!(people(&one), people(&grouped));
    }

    #[test]
    fn a_row_says_only_what_sets_somebody_apart() {
        assert_eq!(role_note(0, &no_tags()), None);
        assert_eq!(role_note(50, &no_tags()).as_deref(), Some("Moderator"));
        assert_eq!(role_note(100, &no_tags()).as_deref(), Some("Admin"));
    }

    #[test]
    fn grouped_by_power_tag_then_by_name() {
        let members = members();
        let list = member_rows(&members, &no_tags(), &query(""), UNKNOWN);
        assert_eq!(
            names(&members, &list),
            [
                "Founder — 1",
                "Ann",
                "Admin — 2",
                "Rex",
                "Root",
                "Moderator — 1",
                "Mod",
                "Member — 3",
                "Alice",
                "bob",
                "zoe",
            ]
        );
        assert_eq!(list.matched, 7);
    }

    #[test]
    fn room_tags_name_the_groups() {
        let members = members();
        let tags = diddy_core::senders::parse_tags(&serde_json::json!({
            "100": { "name": "Crew" },
        }));
        let list = member_rows(&members, &tags, &query("@r"), UNKNOWN);
        assert_eq!(names(&members, &list), ["Crew — 2", "Rex", "Root"]);
    }

    #[test]
    fn offline_members_and_bots_come_last() {
        let mut members = members();
        members[6].bot = true; // Rex
        let online = ["@zoe:example.org", "@root:example.org", "@rex:example.org"];
        let present = |id: &str| match id {
            "@ann:example.org" => Standing::Untold,
            "@bob:example.org" => Standing::Unknown,
            id if online.contains(&id) => Standing::Online,
            _ => Standing::Offline,
        };
        let list = member_rows(&members, &no_tags(), &query(""), present);
        assert_eq!(
            names(&members, &list),
            [
                "Admin — 1",
                "Root",
                // Nobody asked about bob yet.
                "Member — 2",
                "bob",
                "zoe",
                "Bots — 1",
                "Rex",
                // A refusal counts as offline once others have a presence.
                "Offline — 3",
                "(Ann)",
                "(Mod)",
                "(Alice)",
            ]
        );
    }

    #[test]
    fn without_presence_from_others_nobody_is_offline() {
        let members = members();
        // Only the user's own presence is known; the server says a bare
        // "offline" about everybody else.
        let present = |id: &str| match id {
            "@alice:example.org" => Standing::Online,
            _ => Standing::Untold,
        };
        let list = member_rows(&members, &no_tags(), &query(""), present);
        assert!(
            !names(&members, &list)
                .iter()
                .any(|row| row.starts_with("Offline"))
        );
    }

    #[test]
    fn a_bare_offline_is_not_an_answer() {
        let presence = |state, last_active_ago| UserPresence {
            user_id: "@ada:example.org".into(),
            state,
            status_msg: None,
            last_active_ago,
        };
        assert_eq!(standing(&presence(Presence::Idle, None)), Standing::Online);
        assert_eq!(
            standing(&presence(Presence::Invisible, Some(5))),
            Standing::Offline
        );
        assert_eq!(
            standing(&presence(Presence::Invisible, None)),
            Standing::Untold
        );
    }

    #[test]
    fn filter_by_membership_and_search_by_name_or_id() {
        let mut members = members();
        members[0].display_name = Some("Someone Else".into());
        let list = |filter, search| {
            let query = MemberQuery {
                filter,
                ..query(search)
            };
            names(
                &members,
                &member_rows(&members, &no_tags(), &query, UNKNOWN),
            )
        };
        assert_eq!(list(Membership::Joined, " ALI "), ["Member — 1", "Alice"]);
        // By ID, although the display name differs.
        assert_eq!(
            list(Membership::Joined, "@zoe"),
            ["Member — 1", "Someone Else"]
        );
        assert_eq!(list(Membership::Invited, ""), ["Admin — 1", "Ivy"]);
        assert!(list(Membership::Invited, "bob").is_empty());
        assert!(list(Membership::Banned, "").is_empty());
    }

    #[test]
    fn the_server_only_counts_when_it_is_typed() {
        let id = "@alice:matrix.org";
        assert_eq!(searched_id(id, "mat"), "alice");
        assert_eq!(searched_id(id, "@ali"), "@alice");
        assert_eq!(searched_id(id, "alice:mat"), "alice:matrix.org");
        assert_eq!(searched_id(id, "@alice:mat"), id);
        assert_eq!(searched_id(id, ":matrix.org"), "alice:matrix.org");
        assert_eq!(searched_id("odd", "o"), "odd");
        assert_eq!(searched_id("#rust:matrix.org", "mat"), "rust");
        assert_eq!(searched_id("#rust:matrix.org", "rust:m"), "rust:matrix.org");

        let members = members();
        let found = |search: &str| {
            let list = member_rows(&members, &no_tags(), &query(search), UNKNOWN);
            names(&members, &list).len()
        };
        assert_eq!(found("example"), 0);
        assert!(found(":example.org") > 0);
    }

    /// A room with `joined` people in it and one who is invited.
    fn room(joined: usize) -> Arc<RoomMembers> {
        let joined = (0..joined).rev().map(|n| {
            let power = if n % 50 == 0 { 100 } else { 0 };
            member(&format!("Member{n:04}"), power, Membership::Joined)
        });
        let invited = member("Ivy", 0, Membership::Invited);
        Arc::new(RoomMembers {
            members: joined.chain([invited]).collect(),
            ..Default::default()
        })
    }

    #[test]
    fn settings_queries_share_one_roster_index() {
        let mut list = SettingsMembers::new(Arc::unwrap_or_clone(room(600)));
        for (filter, search, sort) in [
            (Membership::Joined, "", MemberSort::AToZ),
            (Membership::Joined, "ER05", MemberSort::ZToA),
            (Membership::Invited, "@IVY", MemberSort::Newest),
            (Membership::Joined, "", MemberSort::Oldest),
        ] {
            let query = MemberQuery {
                filter,
                sort,
                ..query(search)
            };
            let expected = member_rows(&list.room.members, &list.room.power_tags, &query, UNKNOWN);
            assert_eq!(list.rows(&query), expected);
        }

        // A key absent from the source names catches rebuilding on each query.
        list.index.keys[0].0 = "sentinel".into();
        assert_eq!(list.rows(&query("sentinel")).matched, 1);
    }

    #[test]
    fn a_big_room_is_read_with_the_rows_of_its_view() {
        let list = room(600);
        for (filter, search, one_list) in [
            (Membership::Joined, "", false),
            (Membership::Joined, "er05", true),
            (Membership::Invited, "", false),
        ] {
            let view = MemberView {
                filter,
                sort: MemberSort::ZToA,
                search: search.into(),
                one_list,
            };
            let read = ReadMembers::new(list.clone(), view.clone());
            assert_eq!(read.joined, 600);
            let expected = member_rows(
                &list.members,
                &list.power_tags,
                &MemberQuery {
                    filter,
                    sort: MemberSort::ZToA,
                    ..query(search)
                },
                |_| Standing::Unknown,
            );
            let expected = if one_list {
                expected.in_one()
            } else {
                expected
            };
            assert_eq!(read.rows, Some((view, expected)));
        }
    }

    #[test]
    fn requests_to_join_stand_without_titles() {
        let mut list = Arc::unwrap_or_clone(room(3));
        list.members.push(member("Kim", 0, Membership::Knocked));
        let view = MemberView {
            filter: Membership::Knocked,
            sort: MemberSort::AToZ,
            search: String::new(),
            one_list: false,
        };
        let index = MemberSearchIndex::build(&list.members);
        let rows = view.rows(&list, &index, None, |_| Standing::Offline);
        assert_eq!(names(&list.members, &rows), ["Kim"]);
    }

    #[test]
    fn the_menu_moderates_others_as_far_as_the_level_goes() {
        let mut list = Arc::unwrap_or_clone(room(3));
        list.moderator.own_power = 50;
        list.members.push(member("Kim", 0, Membership::Joined));
        let kim = "@kim:example.org";
        assert_eq!(
            moderation_actions(&list, kim, Some("@me:example.org")),
            [ModerationAction::Kick, ModerationAction::Ban]
        );
        assert_eq!(moderation_actions(&list, kim, Some(kim)), []);
        assert_eq!(moderation_actions(&list, "@nobody:x", None), []);
    }

    #[test]
    fn the_rows_of_a_small_room_wait_for_who_is_online() {
        let view = MemberView {
            filter: Membership::Joined,
            sort: MemberSort::AToZ,
            search: String::new(),
            one_list: false,
        };
        let read = ReadMembers::new(room(GROUPED_MEMBERS), view.clone());
        assert_eq!((read.joined, &read.rows), (GROUPED_MEMBERS, &None));
        let away = |user_id: &str| match user_id {
            "@member0001:example.org" => Standing::Offline,
            _ => Standing::Online,
        };
        let rows = view.rows(&read.list, &read.index, None, away);
        let last = MemberRow::Member {
            index: GROUPED_MEMBERS - 2,
            offline: true,
        };
        assert_eq!(rows.rows.last(), Some(&last));
        assert!(
            ReadMembers::new(room(GROUPED_MEMBERS + 1), view)
                .rows
                .is_some()
        );
        assert!(reads_at_once(READ_AT_ONCE) && !reads_at_once(READ_AT_ONCE + 1));
    }

    #[test]
    fn a_row_is_about_its_member_alone() {
        let list = members();
        let rows = member_rows(&list, &no_tags(), &query(""), |_| Standing::Unknown).rows;
        assert!(rows_show(&rows, &list, "@zoe:example.org"));
        // Invited, so not listed.
        assert!(!rows_show(&rows, &list, "@ivy:example.org"));
        // The header and the first member.
        assert!(rows_show(&rows[..2], &list, "@ann:example.org"));
        assert!(!rows_show(&rows[..2], &list, "@zoe:example.org"));
        assert!(!rows_show(&rows, &[], "@zoe:example.org"));
    }

    #[test]
    fn date_sort_still_searches_names_and_ids() {
        let mut members = members();
        members[0].display_name = Some("Änne".into());
        for search in ["ÄNNE", "anne", "@ZOE"] {
            let query = MemberQuery {
                sort: MemberSort::Newest,
                ..query(search)
            };
            let list = member_rows(&members, &no_tags(), &query, UNKNOWN);
            assert_eq!(names(&members, &list), ["Member — 1", "Änne"]);
        }
    }

    #[test]
    fn sorts_within_a_power_level() {
        let mut members = vec![
            member("b", 0, Membership::Left),
            member("a", 0, Membership::Left),
            member("c", 0, Membership::Left),
            member("boss", 100, Membership::Left),
        ];
        members[0].since = Some(300);
        members[1].since = Some(100);
        members[2].since = Some(200);
        let order = |sort| {
            let query = MemberQuery {
                filter: Membership::Left,
                sort,
                ..query("")
            };
            names(
                &members,
                &member_rows(&members, &no_tags(), &query, UNKNOWN),
            )
        };
        assert_eq!(
            order(MemberSort::AToZ),
            ["Admin — 1", "boss", "Member — 3", "a", "b", "c"]
        );
        assert_eq!(order(MemberSort::ZToA)[2..], ["Member — 3", "c", "b", "a"]);
        assert_eq!(
            order(MemberSort::Newest)[2..],
            ["Member — 3", "b", "c", "a"]
        );
        assert_eq!(
            order(MemberSort::Oldest)[2..],
            ["Member — 3", "a", "c", "b"]
        );
    }

    #[test]
    fn only_reachable_members_have_a_badge() {
        assert_eq!(member_badge(Some(Presence::Idle)), Some(Presence::Idle));
        assert_eq!(member_badge(Some(Presence::Invisible)), None);
        assert_eq!(member_badge(None), None);
    }

    #[test]
    fn the_second_line_is_the_status_or_that_it_is_a_bot() {
        assert_eq!(
            member_subtitle(Some("  \n At lunch \nback soon"), false).as_deref(),
            Some("At lunch")
        );
        assert_eq!(member_subtitle(Some("  "), false), None);
        assert_eq!(member_subtitle(None, false), None);
        assert_eq!(member_subtitle(Some(""), true).as_deref(), Some("Bot"));
        assert_eq!(member_subtitle(Some("Away"), true).as_deref(), Some("Away"));
    }

    #[test]
    fn member_search_chip_wording() {
        assert_eq!(member_result_label(0), "No Results");
        assert_eq!(member_result_label(1), "1 Result");
        assert_eq!(member_result_label(12), "12 Results");
    }

    #[test]
    fn member_counts_are_shortened_like_millify() {
        assert_eq!(compact_count(0), "0");
        assert_eq!(compact_count(999), "999");
        assert_eq!(compact_count(1_000), "1K");
        assert_eq!(compact_count(1_234), "1.2K");
        assert_eq!(compact_count(15_300), "15.3K");
        assert_eq!(compact_count(999_999), "1000K");
        assert_eq!(compact_count(2_000_000), "2M");
    }

    #[test]
    fn the_lobby_shows_the_members_of_its_space() {
        let lobby = Page::Lobby("!space".into());
        assert_eq!(
            drawer_room(true, Some(&lobby), Some("!room")),
            Some("!space")
        );
        assert_eq!(drawer_room(true, None, Some("!room")), Some("!room"));
        assert_eq!(drawer_room(true, None, None), None);
        assert_eq!(drawer_room(false, Some(&lobby), Some("!room")), None);
    }
}
