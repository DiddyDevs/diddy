//! Pure view-model for invites and the member list: grouping, ordering,
//! filtering and wording, kept free of GPUI so it can be tested.

use std::cmp::Reverse;

use diddy_core::{InviteKind, InviteSummary, MemberSummary};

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

/// One row of the member list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberRow {
    Header {
        label: &'static str,
        count: usize,
    },
    /// Index into the member list.
    Member(usize),
}

/// The order of the member list, as indices: joined before invited, then by
/// power level, then by name. Sorted once per load; filtering keeps it.
pub fn member_order(members: &[MemberSummary]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..members.len()).collect();
    order.sort_by_cached_key(|&ix| {
        let member = &members[ix];
        (
            member.invited,
            Reverse(member.power_level),
            member.name().to_lowercase(),
            member.user_id.clone(),
        )
    });
    order
}

/// The rows for the members whose name or ID contains `filter`.
pub fn member_rows(members: &[MemberSummary], order: &[usize], filter: &str) -> Vec<MemberRow> {
    let needle = filter.trim().to_lowercase();
    let matches = |ix: &usize| {
        let member = &members[*ix];
        needle.is_empty()
            || member.name().to_lowercase().contains(&needle)
            || member.user_id.to_lowercase().contains(&needle)
    };
    let mut rows = Vec::new();
    for (invited, label) in [(false, "Joined"), (true, "Invited")] {
        let section: Vec<usize> = order
            .iter()
            .copied()
            .filter(|&ix| members[ix].invited == invited)
            .filter(matches)
            .collect();
        if !section.is_empty() {
            rows.push(MemberRow::Header {
                label,
                count: section.len(),
            });
            rows.extend(section.into_iter().map(MemberRow::Member));
        }
    }
    rows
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

    fn member(name: &str, power: i64, invited: bool) -> MemberSummary {
        MemberSummary {
            user_id: format!("@{}:example.org", name.to_lowercase()),
            display_name: Some(name.into()),
            avatar_url: None,
            power_level: power,
            invited,
        }
    }

    fn names(members: &[MemberSummary], rows: &[MemberRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                MemberRow::Header { label, count } => format!("{label} {count}"),
                MemberRow::Member(ix) => members[*ix].name().to_owned(),
            })
            .collect()
    }

    fn members() -> Vec<MemberSummary> {
        vec![
            member("zoe", 0, false),
            member("Ivy", 100, true),
            member("bob", 0, false),
            member("Mod", 50, false),
            member("Alice", 0, false),
            member("Root", 100, false),
        ]
    }

    #[test]
    fn joined_first_then_power_then_name() {
        let members = members();
        let rows = member_rows(&members, &member_order(&members), "");
        assert_eq!(
            names(&members, &rows),
            [
                "Joined 5",
                "Root",
                "Mod",
                "Alice",
                "bob",
                "zoe",
                "Invited 1",
                "Ivy"
            ]
        );
    }

    #[test]
    fn filter_matches_name_or_id_and_drops_empty_sections() {
        let mut members = members();
        members[0].display_name = Some("Someone Else".into());
        let order = member_order(&members);
        let filtered = |filter| names(&members, &member_rows(&members, &order, filter));
        assert_eq!(filtered(" ALI "), ["Joined 1", "Alice"]);
        // By ID, although the display name differs.
        assert_eq!(filtered("@zoe"), ["Joined 1", "Someone Else"]);
        assert_eq!(filtered("ivy"), ["Invited 1", "Ivy"]);
        assert!(filtered("nobody").is_empty());
    }
}
