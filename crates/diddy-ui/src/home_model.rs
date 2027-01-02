//! What the home page shows: which conversations to go back to, how it greets
//! and when it takes an account for a new one. Kept free of GPUI.

use std::time::Duration;

use diddy_core::{InviteSummary, RoomSummary};

use crate::inbox_model::{InviteGroup, invite_group};
use crate::rail::Unread;

/// Rows of each part. More is what the room list is for.
const MOST_UNREAD: usize = 6;
const MOST_RECENT: usize = 6;
const MOST_INVITES: usize = 3;

/// How long an account without rooms counts as one whose rooms are on their
/// way: the first sync after signing in takes a moment.
pub const FIRST_SYNC: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeState {
    /// Nothing is known yet.
    Loading,
    /// No conversations at all: how to get one.
    Fresh,
    /// The conversations to go back to.
    Rooms,
}

pub fn show_recovery_card(
    home: HomeState,
    account: Option<&str>,
    reminder_for: Option<&str>,
    guide_ahead: bool,
    missing: bool,
) -> bool {
    home != HomeState::Loading
        && account.is_some()
        && account == reminder_for
        && !guide_ahead
        && missing
}

pub fn home_state(rooms: usize, invites: usize, waited: Duration) -> HomeState {
    if rooms > 0 || invites > 0 {
        HomeState::Rooms
    } else if waited < FIRST_SYNC {
        HomeState::Loading
    } else {
        HomeState::Fresh
    }
}

/// The conversations of the home page, each in one of the two lists, as
/// indices into the rooms: only the rows in sight are looked up and copied.
#[derive(Debug, Default, PartialEq)]
pub struct Conversations {
    /// Mentions first, then direct chats, then the most recent.
    pub unread: Vec<usize>,
    /// How many are unread in all.
    pub unread_total: usize,
    pub recent: Vec<usize>,
}

/// Picks them from `rooms`, which come most recent first. Closed direct chats
/// stay closed and replaced rooms stay hidden. `all_unread` lists every unread
/// one instead of the first few.
pub fn conversations(rooms: &[RoomSummary], all_unread: bool) -> Conversations {
    let (mut unread, recent): (Vec<_>, Vec<_>) = (0..rooms.len())
        .filter(|&index| rooms[index].is_listed())
        .partition(|&index| !Unread::of(&rooms[index]).is_empty());
    let unread_total = unread.len();
    unread.sort_by_key(|&index| {
        let room = &rooms[index];
        (room.unread_highlights == 0, !room.is_direct)
    });
    if !all_unread {
        unread.truncate(MOST_UNREAD);
    }
    Conversations {
        unread,
        unread_total,
        recent: recent.into_iter().take(MOST_RECENT).collect(),
    }
}

/// The invitations shown right on the home page, and how many more there are.
/// What looks like spam is left to the Invites page.
pub fn home_invites(invites: &[InviteSummary]) -> (Vec<&InviteSummary>, usize) {
    let shown: Vec<_> = invites
        .iter()
        .filter(|invite| invite_group(invite, None) != InviteGroup::Spam)
        .take(MOST_INVITES)
        .collect();
    let more = invites.len() - shown.len();
    (shown, more)
}

/// "Good morning, Ava", by the hour of the day.
pub fn greeting(hour: u32, name: &str) -> String {
    let name = name.trim();
    let greeting = match hour {
        5..=11 => diddy_i18n::t!("Good morning"),
        12..=17 => diddy_i18n::t!("Good afternoon"),
        _ => diddy_i18n::t!("Good evening"),
    };
    if name.is_empty() {
        greeting.to_owned()
    } else {
        format!("{greeting}, {name}")
    }
}

/// The line under the greeting.
pub fn summary(state: HomeState, unread: usize) -> String {
    match state {
        HomeState::Loading => diddy_i18n::t!("Getting your conversations…").to_owned(),
        HomeState::Fresh => {
            diddy_i18n::t!("Start a conversation with a Matrix ID or join a room with its address.")
                .to_owned()
        }
        HomeState::Rooms if unread == 0 => diddy_i18n::t!("You are all caught up.").to_owned(),
        HomeState::Rooms => diddy_i18n::tn!(
            "{{count}} unread conversation",
            "{{count}} unread conversations",
            unread
        ),
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::NotificationLevel;
    use diddy_core::membership::InviteKind;

    use super::*;

    #[test]
    fn recovery_card_waits_for_the_guide_and_the_current_accounts_preference() {
        let me = Some("@me:example.org");
        for home in [HomeState::Fresh, HomeState::Rooms] {
            assert!(show_recovery_card(home, me, me, false, true));
            assert!(!show_recovery_card(home, me, None, false, true));
            assert!(!show_recovery_card(
                home,
                me,
                Some("@other:example.org"),
                false,
                true
            ));
            assert!(!show_recovery_card(home, me, me, true, true));
            assert!(!show_recovery_card(home, me, me, false, false));
        }
        assert!(!show_recovery_card(HomeState::Loading, me, me, false, true));
        assert!(!show_recovery_card(
            HomeState::Rooms,
            None,
            None,
            false,
            true
        ));
    }

    fn room(id: &str, unread: u64, mentions: u64) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: id.into(),
            unread_notifications: unread,
            unread_highlights: mentions,
            ..Default::default()
        }
    }

    fn ids<'a>(rooms: &'a [RoomSummary], shown: &[usize]) -> Vec<&'a str> {
        shown
            .iter()
            .map(|&index| rooms[index].id.as_str())
            .collect()
    }

    #[test]
    fn each_conversation_is_in_one_list_with_mentions_first() {
        let mut muted = room("muted", 9, 0);
        muted.notification_level = NotificationLevel::Mute;
        let mut closed = room("closed", 0, 0);
        closed.is_closed = true;
        let rooms = [
            room("read", 0, 0),
            room("new", 2, 0),
            muted,
            closed,
            RoomSummary {
                is_replaced: true,
                ..room("old", 2, 1)
            },
            RoomSummary {
                is_direct: true,
                ..room("chat", 1, 0)
            },
            room("ping", 1, 1),
        ];
        let home = conversations(&rooms, false);
        assert_eq!(ids(&rooms, &home.unread), ["ping", "chat", "new"]);
        assert_eq!(home.unread_total, 3);
        assert_eq!(ids(&rooms, &home.recent), ["read", "muted"]);
    }

    #[test]
    fn long_lists_are_cut_but_counted() {
        let rooms: Vec<_> = (0..30).map(|n| room(&n.to_string(), n % 2, 0)).collect();
        assert_eq!(conversations(&rooms, true).unread.len(), 15);
        let home = conversations(&rooms, false);
        assert_eq!(home.unread.len(), MOST_UNREAD);
        assert_eq!(home.unread_total, 15);
        assert_eq!(home.recent.len(), MOST_RECENT);
    }

    #[test]
    fn an_account_without_rooms_is_new_once_the_first_sync_had_its_time() {
        let second = Duration::from_secs(1);
        assert_eq!(home_state(0, 0, second), HomeState::Loading);
        assert_eq!(home_state(0, 0, FIRST_SYNC), HomeState::Fresh);
        let hint = summary(HomeState::Fresh, 0);
        assert!(hint.contains("Matrix ID") && hint.contains("address"));
        assert_eq!(home_state(1, 0, second), HomeState::Rooms);
        assert_eq!(home_state(0, 1, second), HomeState::Rooms);
    }

    #[test]
    fn the_greeting_follows_the_clock() {
        assert_eq!(greeting(5, "Ava"), "Good morning, Ava");
        assert_eq!(greeting(12, "Ava"), "Good afternoon, Ava");
        assert_eq!(greeting(18, " "), "Good evening");
        assert_eq!(greeting(2, "Ava"), "Good evening, Ava");
        assert_eq!(summary(HomeState::Rooms, 0), "You are all caught up.");
        assert_eq!(summary(HomeState::Rooms, 1), "1 unread conversation");
        assert_eq!(summary(HomeState::Rooms, 3), "3 unread conversations");
    }

    #[test]
    fn spam_invites_stay_on_their_page() {
        let invite = |id: &str, name: &str| InviteSummary {
            room_id: id.into(),
            name: name.into(),
            avatar_url: None,
            kind: InviteKind::Room,
            inviter_id: Some("@mia:x".into()),
            inviter_name: None,
        };
        let invites = [
            invite("!a", "Design"),
            invite("!b", "porn"),
            invite("!c", "Books"),
            invite("!d", "Music"),
            invite("!e", "Films"),
        ];
        let (shown, more) = home_invites(&invites);
        let shown: Vec<_> = shown.iter().map(|invite| invite.name.as_str()).collect();
        assert_eq!(shown, ["Design", "Books", "Music"]);
        assert_eq!(more, 2);
        assert_eq!(home_invites(&[]), (Vec::new(), 0));
    }
}
