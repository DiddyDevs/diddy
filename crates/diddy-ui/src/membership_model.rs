//! Pure view-model for invites and the member list: grouping, ordering,
//! filtering and wording, kept free of GPUI so it can be tested.

use std::collections::BTreeMap;

use diddy_core::membership::CREATOR_POWER;
use diddy_core::senders::{creator_tag, power_tag};
use diddy_core::{
    InviteKind, InviteSummary, MemberSort, MemberSummary, Membership, PowerTag, Presence,
};

/// One row of the invite list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteRow<'a> {
    Header(&'static str),
    Invite(&'a InviteSummary),
}

/// Invites grouped into direct messages, rooms and spaces. Empty groups have
/// no header; within a group the given order (most recent first) is kept.
pub fn invite_rows(invites: &[InviteSummary]) -> Vec<InviteRow<'_>> {
    let groups = [
        (InviteKind::DirectMessage, "Direct messages"),
        (InviteKind::Room, "Rooms"),
        (InviteKind::Space, "Spaces"),
    ];
    let mut rows = Vec::new();
    for (kind, header) in groups {
        let mut group = invites.iter().filter(|i| i.kind == kind).peekable();
        if group.peek().is_some() {
            rows.push(InviteRow::Header(header));
            rows.extend(group.map(InviteRow::Invite));
        }
    }
    rows
}

/// `rows` without the invites of folded groups; their headers stay.
pub fn unfolded_invite_rows<'a>(
    rows: Vec<InviteRow<'a>>,
    folded: impl Fn(&str) -> bool,
) -> Vec<InviteRow<'a>> {
    let mut hidden = false;
    rows.into_iter()
        .filter(|row| match row {
            InviteRow::Header(header) => {
                hidden = folded(header);
                true
            }
            InviteRow::Invite(_) => !hidden,
        })
        .collect()
}

/// Who sent an invite: the profile name, else the Matrix ID.
pub fn inviter(invite: &InviteSummary) -> Option<&str> {
    invite
        .inviter_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(invite.inviter_id.as_deref())
}

/// The line under an invite's name.
pub fn invite_description(invite: &InviteSummary) -> String {
    let kind = match invite.kind {
        InviteKind::DirectMessage => "Direct message",
        InviteKind::Room => "Room",
        InviteKind::Space => "Space",
    };
    match inviter(invite) {
        Some(inviter) => format!("{kind} · from {inviter}"),
        None => kind.to_owned(),
    }
}

/// Tooltip of the filter button.
pub fn filter_title(filter: Membership) -> String {
    format!("Show: {}", filter.label())
}

/// Tooltip of the sort button.
pub fn sort_title(sort: MemberSort) -> String {
    format!("Sort: {}", sort.label())
}

/// Shown when nobody has the chosen membership.
pub fn no_members_label(filter: Membership) -> String {
    format!("No \"{}\" Members", filter.label())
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
        format!("{label} — {count}")
    }
}

/// The rows of the member list and how many members they hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemberList {
    pub rows: Vec<MemberRow>,
    /// Members with the chosen membership that match the search.
    pub matched: usize,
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

/// The member list like the previous client's: the members with the chosen
/// membership that match the search, ordered by power level and then by the
/// chosen sort. Those who are online are grouped under their power tag, bots
/// follow under "Bots", and everyone offline comes last under "Offline".
///
/// `present` tells whether somebody is online (or idle, or busy): `None`
/// when nothing is known. If nothing is known about anybody but the user,
/// the server does not share presence and there is no "Offline" group.
pub fn member_rows(
    members: &[MemberSummary],
    tags: &BTreeMap<i64, PowerTag>,
    query: &MemberQuery,
    present: impl Fn(&str) -> Option<bool>,
) -> MemberList {
    let needle = query.search.trim().to_lowercase();
    let names: Vec<String> = members
        .iter()
        .map(|member| member.name().to_lowercase())
        .collect();
    let mut shown: Vec<usize> = (0..members.len())
        .filter(|&ix| members[ix].membership == query.filter)
        .filter(|&ix| {
            needle.is_empty()
                || names[ix].contains(&needle)
                || members[ix].user_id.to_lowercase().contains(&needle)
        })
        .collect();
    shown.sort_by(|&a, &b| {
        let (left, right) = (&members[a], &members[b]);
        right
            .power_level
            .cmp(&left.power_level)
            .then_with(|| match query.sort {
                MemberSort::AToZ => names[a].cmp(&names[b]),
                MemberSort::ZToA => names[b].cmp(&names[a]),
                MemberSort::Newest => right.since.cmp(&left.since),
                MemberSort::Oldest => left.since.cmp(&right.since),
            })
            .then_with(|| left.user_id.cmp(&right.user_id))
    });

    let (bots, people): (Vec<usize>, Vec<usize>) =
        shown.iter().copied().partition(|&ix| members[ix].bot);
    let presence: Vec<Option<bool>> = people
        .iter()
        .map(|&ix| present(&members[ix].user_id))
        .collect();
    let known = people.iter().zip(&presence).any(|(&ix, state)| {
        state.is_some() && Some(members[ix].user_id.as_str()) != query.own_user_id
    });
    let (online, offline): (Vec<usize>, Vec<usize>) = if known {
        let mut online = Vec::new();
        let mut offline = Vec::new();
        for (&ix, state) in people.iter().zip(&presence) {
            if *state == Some(true) {
                online.push(ix);
            } else {
                offline.push(ix);
            }
        }
        (online, offline)
    } else {
        (people, Vec::new())
    };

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
        push_group(tag.name, group, false);
    }
    push_group("Bots".to_owned(), &bots, false);
    push_group("Offline".to_owned(), &offline, true);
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

/// The previous client shows the member search only from this many joined
/// members (`MEMBER_SEARCH_MIN`), or while a search is typed.
pub const MEMBER_SEARCH_MIN: u64 = 20;

pub fn member_search_visible(joined: u64, query: &str) -> bool {
    joined >= MEMBER_SEARCH_MIN || !query.is_empty()
}

/// The chip in the member search: "No Results", "1 Result", "n Results".
pub fn member_result_label(results: usize) -> String {
    match results {
        0 => "No Results".to_owned(),
        1 => "1 Result".to_owned(),
        n => format!("{n} Results"),
    }
}

/// A count as the previous client's `millify` writes it next to "Members":
/// 999, 1K, 1.2K, 15.3K, 2M. Like `millify`, the unit follows the number's
/// size before rounding, so 999,999 is "1000K".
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

#[cfg(test)]
mod tests {
    use super::*;

    fn invite(id: &str, kind: InviteKind, from: Option<&str>) -> InviteSummary {
        InviteSummary {
            room_id: id.into(),
            name: id.into(),
            avatar_url: None,
            kind,
            inviter_id: from.map(|name| format!("@{name}:example.org")),
            inviter_name: None,
        }
    }

    #[test]
    fn invites_are_grouped_by_kind_keeping_their_order() {
        let invites = [
            invite("!r1", InviteKind::Room, None),
            invite("!d1", InviteKind::DirectMessage, None),
            invite("!r2", InviteKind::Room, None),
        ];
        let rows: Vec<&str> = invite_rows(&invites)
            .iter()
            .map(|row| match row {
                InviteRow::Header(header) => *header,
                InviteRow::Invite(invite) => &invite.room_id,
            })
            .collect();
        assert_eq!(rows, ["Direct messages", "!d1", "Rooms", "!r1", "!r2"]);
        assert!(invite_rows(&[]).is_empty());
    }

    #[test]
    fn a_folded_invite_group_keeps_only_its_header() {
        let invites = [
            invite("!r1", InviteKind::Room, None),
            invite("!d1", InviteKind::DirectMessage, None),
            invite("!s1", InviteKind::Space, None),
        ];
        let rows: Vec<&str> =
            unfolded_invite_rows(invite_rows(&invites), |group| group == "Direct messages")
                .iter()
                .map(|row| match row {
                    InviteRow::Header(header) => *header,
                    InviteRow::Invite(invite) => &invite.room_id,
                })
                .collect();
        assert_eq!(rows, ["Direct messages", "Rooms", "!r1", "Spaces", "!s1"]);
    }

    #[test]
    fn invite_wording_names_the_inviter() {
        let mut dm = invite("!d", InviteKind::DirectMessage, Some("alice"));
        assert_eq!(
            invite_description(&dm),
            "Direct message · from @alice:example.org"
        );
        dm.inviter_name = Some("Alice".into());
        assert_eq!(invite_description(&dm), "Direct message · from Alice");
        assert_eq!(
            invite_description(&invite("!s", InviteKind::Space, None)),
            "Space"
        );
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

    const UNKNOWN: fn(&str) -> Option<bool> = |_| None;

    fn no_tags() -> BTreeMap<i64, PowerTag> {
        BTreeMap::new()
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
            "@ann:example.org" => None,
            id => Some(online.contains(&id)),
        };
        let list = member_rows(&members, &no_tags(), &query(""), present);
        assert_eq!(
            names(&members, &list),
            [
                "Admin — 1",
                "Root",
                "Member — 1",
                "zoe",
                "Bots — 1",
                "Rex",
                // Unknown presence counts as offline once others have one.
                "Offline — 4",
                "(Ann)",
                "(Mod)",
                "(Alice)",
                "(bob)",
            ]
        );
    }

    #[test]
    fn without_presence_from_others_nobody_is_offline() {
        let members = members();
        // Only the user's own presence is known.
        let present = |id: &str| (id == "@alice:example.org").then_some(true);
        let list = member_rows(&members, &no_tags(), &query(""), present);
        assert!(
            !names(&members, &list)
                .iter()
                .any(|row| row.starts_with("Offline"))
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
    fn filter_and_sort_wording() {
        assert_eq!(filter_title(Membership::Joined), "Show: Joined");
        assert_eq!(sort_title(MemberSort::AToZ), "Sort: A to Z");
        assert_eq!(
            no_members_label(Membership::Kicked),
            "No \"Kicked\" Members"
        );
        let labels: Vec<_> = Membership::ALL.iter().map(|m| m.label()).collect();
        assert_eq!(labels, ["Joined", "Invited", "Left", "Kicked", "Banned"]);
        let labels: Vec<_> = MemberSort::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(labels, ["A to Z", "Z to A", "Newest", "Oldest"]);
    }

    #[test]
    fn only_reachable_members_have_a_badge() {
        assert_eq!(member_badge(Some(Presence::Idle)), Some(Presence::Idle));
        assert_eq!(member_badge(Some(Presence::Invisible)), None);
        assert_eq!(member_badge(None), None);
    }

    #[test]
    fn member_search_shows_from_twenty_members_or_while_typing() {
        assert!(!member_search_visible(19, ""));
        assert!(member_search_visible(20, ""));
        assert!(member_search_visible(3, "al"));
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
}
