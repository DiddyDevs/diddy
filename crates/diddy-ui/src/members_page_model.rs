//! Rules of the room settings' "Members" page, kept free of GPUI: how much of
//! a long list is drawn, what a row says, and who may be unbanned. The list
//! itself (grouping, filter, sort, search) is [`crate::membership_model`].

use std::rc::Rc;

use crate::membership_model::SettingsMembers;
use diddy_core::membership::CREATOR_POWER;
use diddy_core::{MemberSummary, Membership, RoomMembers};

/// A local fallback is useful on first load, but must not replace a
/// previously fetched roster or re-enable moderation.
pub fn update_roster(
    cached: &mut Option<Rc<SettingsMembers>>,
    result: Result<RoomMembers, String>,
) -> Result<(), String> {
    let room = result?;
    let incomplete = room.incomplete;
    if !incomplete || cached.is_none() {
        *cached = Some(Rc::new(SettingsMembers::new(room)));
    }
    if incomplete {
        return Err(diddy_i18n::t!(
            "The server could not be reached; this list may be incomplete."
        )
        .to_owned());
    }
    Ok(())
}

/// Load feedback is independent of the last successful roster. Only a
/// current roster can be used for moderation.
#[derive(Debug, PartialEq, Eq)]
pub enum MemberStatus<'a> {
    Loading,
    Retry(&'a str),
    Current,
}

impl MemberStatus<'_> {
    pub fn can_unban(&self, unbanning: bool) -> bool {
        !unbanning && *self == Self::Current
    }
}

pub fn member_status(cached: bool, loading: bool, error: Option<&str>) -> MemberStatus<'_> {
    if let Some(error) = error {
        MemberStatus::Retry(error)
    } else if loading || !cached {
        MemberStatus::Loading
    } else {
        MemberStatus::Current
    }
}

/// Rows drawn at first and added by each "Show more": the page is not
/// virtualised, and a big room has thousands of members.
pub const PAGE_SIZE: usize = 50;

/// How many of `total` rows are drawn after `pages` pages were asked for.
pub fn visible_count(total: usize, pages: usize) -> usize {
    total.min(pages.max(1).saturating_mul(PAGE_SIZE))
}

/// The label of the button that draws more rows, if rows are left.
pub fn show_more_label(total: usize, visible: usize) -> Option<String> {
    let left = total.checked_sub(visible).filter(|left| *left > 0)?;
    Some(diddy_i18n::t!("Show more ({{left}} left)", left = left))
}

/// The second line of a member's row: their ID, and when they got into the
/// state the filter shows (`since` as a date, when known).
pub fn member_detail(member: &MemberSummary, since: Option<&str>) -> String {
    let verb = match member.membership {
        Membership::Joined => diddy_i18n::t!("Joined"),
        Membership::Invited => diddy_i18n::t!("Invited"),
        Membership::Knocked => diddy_i18n::t!("Asked to join"),
        Membership::Left => diddy_i18n::t!("Left"),
        Membership::Kicked => diddy_i18n::t!("Kicked"),
        Membership::Banned => diddy_i18n::t!("Banned"),
    };
    match since.filter(|date| !date.is_empty()) {
        Some(date) => diddy_i18n::t!(
            "{{id}} · {{verb}} {{date}}",
            id = member.user_id,
            verb = verb,
            date = date.replace(' ', "\u{a0}")
        ),
        None => member.user_id.clone(),
    }
}

/// The count under the filter: "12 members", "1 member".
pub fn count_label(membership: Membership, count: usize) -> String {
    let filter = match membership {
        Membership::Knocked => {
            return diddy_i18n::tn!(
                "{{count}} person asked to join",
                "{{count}} people asked to join",
                count
            );
        }
        Membership::Joined => diddy_i18n::t!("Joined"),
        Membership::Invited => diddy_i18n::t!("Invited"),
        Membership::Left => diddy_i18n::t!("Left"),
        Membership::Kicked => diddy_i18n::t!("Kicked"),
        Membership::Banned => diddy_i18n::t!("Banned"),
    }
    .to_lowercase();
    if membership == Membership::Joined {
        diddy_i18n::tn!(
            "{{count}} {{filter}} member",
            "{{count}} {{filter}} members",
            count,
            filter = filter
        )
    } else {
        diddy_i18n::tn!(
            "{{count}} {{filter}} person",
            "{{count}} {{filter}} people",
            count,
            filter = filter
        )
    }
}

/// What the room requires and what the user has, for unbanning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnbanRights {
    /// The user's power level; `None` for a room creator, who is above every
    /// level.
    pub own_level: Option<i64>,
    pub ban: i64,
    pub kick: i64,
}

impl UnbanRights {
    /// Unbanning is a kick of a banned member: it takes both levels, and the
    /// user has to outrank the member (creators outrank everybody but other
    /// creators).
    pub fn may_unban(self, target_level: i64) -> bool {
        match self.own_level {
            None => target_level != CREATOR_POWER,
            Some(own) => own >= self.ban && own >= self.kick && own > target_level,
        }
    }
}

/// Only the newest snapshot can describe all completed unbans.
#[derive(Clone, Debug, Default)]
pub(crate) struct MemberLoads {
    generation: u64,
    loading: bool,
}

impl MemberLoads {
    pub(crate) fn loading(&self) -> bool {
        self.loading
    }

    pub(crate) fn started(&self) -> bool {
        self.generation != 0
    }

    /// Opening or retrying coalesces with a pending load. Each unban needs
    /// a fresh snapshot, even if the moderation call reported an error.
    pub(crate) fn begin(&mut self, after_unban: bool) -> Option<u64> {
        if self.loading && !after_unban {
            return None;
        }
        self.generation += 1;
        self.loading = true;
        Some(self.generation)
    }

    pub(crate) fn finish<T>(&mut self, generation: u64, result: T) -> Option<T> {
        if generation != self.generation || !self.loading {
            return None;
        }
        self.loading = false;
        Some(result)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_unbans_only_publish_the_second_refresh() {
        for stale_first in [true, false] {
            for stale in [Ok("still banned"), Err("old error")] {
                for latest in [Ok("both unbanned"), Err("new error")] {
                    let mut loads = MemberLoads::default();
                    let first = loads.begin(true).expect("refresh after unban");
                    let second = loads.begin(true).expect("refresh after unban");
                    if stale_first {
                        assert_eq!(loads.finish(first, stale), None);
                        assert_eq!(loads.begin(false), None);
                    }
                    assert_eq!(loads.finish(second, latest), Some(latest));
                    if !stale_first {
                        assert_eq!(loads.finish(first, stale), None);
                    }
                    assert!(loads.begin(false).is_some());
                }
            }
        }
    }

    fn member(membership: Membership, since: Option<u64>) -> MemberSummary {
        MemberSummary {
            user_id: "@bob:example.org".to_owned(),
            display_name: None,
            avatar_url: None,
            power_level: 0,
            membership,
            since,
            bot: false,
            reason: None,
        }
    }

    #[test]
    fn initial_failure_offers_retry_without_a_roster() {
        let mut cached = None;
        let error = update_roster(&mut cached, Err("offline".into())).unwrap_err();
        assert!(cached.is_none());
        assert_eq!(
            member_status(false, false, Some(&error)),
            MemberStatus::Retry("offline")
        );
        assert!(
            update_roster(
                &mut cached,
                Ok(RoomMembers {
                    incomplete: true,
                    ..Default::default()
                })
            )
            .is_err()
        );
        assert!(cached.is_some());
    }

    #[test]
    fn cached_refresh_keeps_the_query_and_blocks_unban_until_retry_succeeds() {
        use crate::membership_model::MemberQuery;
        use diddy_core::MemberSort;

        let query = MemberQuery {
            filter: Membership::Banned,
            search: "bob",
            sort: MemberSort::AToZ,
            own_user_id: None,
        };
        let roster = |membership| {
            let mut other = member(Membership::Banned, None);
            other.user_id = "@alice:example.org".into();
            RoomMembers {
                members: vec![member(membership, None), other],
                ..Default::default()
            }
        };
        let mut cached = None;
        update_roster(&mut cached, Ok(roster(Membership::Banned))).unwrap();
        let error = update_roster(&mut cached, Err("offline".into())).unwrap_err();
        let failed = member_status(cached.is_some(), false, Some(&error));
        assert_eq!(failed, MemberStatus::Retry("offline"));
        assert!(!failed.can_unban(false));
        assert!(
            update_roster(
                &mut cached,
                Ok(RoomMembers {
                    incomplete: true,
                    ..Default::default()
                })
            )
            .is_err()
        );
        assert_eq!(cached.as_ref().unwrap().rows(&query).matched, 1);
        let loading = member_status(true, true, None);
        assert_eq!(loading, MemberStatus::Loading);
        assert!(!loading.can_unban(false));
        let retry = update_roster(&mut cached, Ok(roster(Membership::Left)));
        let error = retry.err();
        let current = member_status(cached.is_some(), false, error.as_deref());
        assert_eq!(current, MemberStatus::Current);
        assert!(current.can_unban(false));
        assert!(!current.can_unban(true));
        assert_eq!(cached.unwrap().rows(&query).matched, 0);
    }

    #[test]
    fn rows_are_drawn_in_pages() {
        assert_eq!(visible_count(10, 1), 10);
        assert_eq!(visible_count(120, 1), PAGE_SIZE);
        assert_eq!(visible_count(120, 2), 2 * PAGE_SIZE);
        assert_eq!(visible_count(120, 3), 120);
        // Never less than the first page.
        assert_eq!(visible_count(120, 0), PAGE_SIZE);
        assert_eq!(visible_count(0, 1), 0);
        assert_eq!(visible_count(120, usize::MAX), 120);
    }

    #[test]
    fn show_more_says_how_many_are_left() {
        assert_eq!(
            show_more_label(120, 50).as_deref(),
            Some("Show more (70 left)")
        );
        assert_eq!(show_more_label(50, 50), None);
        assert_eq!(show_more_label(0, 0), None);
    }

    #[test]
    fn a_row_names_the_member_and_when() {
        let banned = member(Membership::Banned, Some(1));
        assert_eq!(
            member_detail(&banned, Some("3/4/2026")),
            "@bob:example.org · Banned 3/4/2026"
        );
        assert_eq!(
            member_detail(&banned, Some("26 Dec 2026")),
            "@bob:example.org · Banned 26\u{a0}Dec\u{a0}2026"
        );
        assert_eq!(member_detail(&banned, None), "@bob:example.org");
        assert_eq!(member_detail(&banned, Some("")), "@bob:example.org");
        let kicked = member(Membership::Kicked, None);
        assert_eq!(
            member_detail(&kicked, Some("today")),
            "@bob:example.org · Kicked today"
        );
    }

    #[test]
    fn the_count_follows_the_filter() {
        assert_eq!(count_label(Membership::Joined, 1), "1 joined member");
        assert_eq!(count_label(Membership::Joined, 12), "12 joined members");
        assert_eq!(count_label(Membership::Banned, 1), "1 banned person");
        assert_eq!(count_label(Membership::Invited, 0), "0 invited people");
        assert_eq!(
            count_label(Membership::Knocked, 1),
            "1 person asked to join"
        );
        assert_eq!(
            count_label(Membership::Knocked, 3),
            "3 people asked to join"
        );
    }

    #[test]
    fn unbanning_takes_the_ban_and_kick_levels() {
        let rights = |own| UnbanRights {
            own_level: Some(own),
            ban: 50,
            kick: 50,
        };
        assert!(rights(100).may_unban(0));
        assert!(rights(50).may_unban(0));
        assert!(!rights(49).may_unban(0));
        // Both levels count.
        let strict_kick = UnbanRights {
            own_level: Some(50),
            ban: 50,
            kick: 75,
        };
        assert!(!strict_kick.may_unban(0));
    }

    #[test]
    fn unbanning_needs_more_power_than_the_member() {
        let admin = UnbanRights {
            own_level: Some(100),
            ban: 50,
            kick: 50,
        };
        assert!(!admin.may_unban(100));
        assert!(admin.may_unban(99));
        assert!(!admin.may_unban(CREATOR_POWER));
    }

    #[test]
    fn a_creator_unbans_everybody_but_other_creators() {
        let creator = UnbanRights {
            own_level: None,
            ban: 50,
            kick: 50,
        };
        assert!(creator.may_unban(100));
        assert!(!creator.may_unban(CREATOR_POWER));
    }
}
