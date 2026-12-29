//! Whose presence to ask the server for, and when. Sliding sync tells nothing about who is
//! online, so what the app shows is only as current as the last time it asked.
//!
//! One round of questions is under way at a time. People who are looked at (an open member panel
//! or profile card) come first, then the partners of direct chats, the latest chats before the
//! others. A server that keeps no presence answers "offline" for everybody or refuses; it is left
//! alone after a few of those.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use diddy_core::{Presence, RoomSummary, UserPresence};

/// People looked at are asked for this often, less often when they are many: no more than one
/// question a second.
const WATCHED_EVERY: Duration = Duration::from_secs(60);
/// Partners of the latest direct chats.
const RECENT_EVERY: Duration = Duration::from_secs(2 * 60);
/// How many direct chats count as the latest: about what a tall room list shows.
const RECENT: usize = 30;
/// Everybody else, people the server refused to tell about, and servers without presence.
const RARELY: Duration = Duration::from_secs(15 * 60);
/// Most people in one round.
const ROUND: usize = 20;
/// After this many answers that say nothing, the server is taken to keep no presence.
const SILENT: usize = 20;
/// Notes about people nobody looks at any more are dropped past this many.
const MAX_NOTES: usize = 2048;

/// Whether the answer shows that the server keeps this person's presence. Synapse with presence
/// turned off says a bare "offline" for everybody.
pub fn tells(presence: &UserPresence) -> bool {
    presence.state != Presence::Invisible
        || presence.last_active_ago.is_some()
        || presence
            .status_msg
            .as_deref()
            .is_some_and(|status| !status.trim().is_empty())
}

/// Partners of the direct chats in the room list, each once, the latest chat first.
pub fn direct_partners(rooms: &[RoomSummary]) -> Vec<&str> {
    let mut chats: Vec<_> = direct_chats(rooms).collect();
    chats.sort_by_key(|(_, recency)| std::cmp::Reverse(*recency));
    let mut seen = HashSet::new();
    chats
        .into_iter()
        .map(|(user_id, _)| user_id)
        .filter(|user_id| seen.insert(*user_id))
        .collect()
}

pub fn direct_chats(rooms: &[RoomSummary]) -> impl Iterator<Item = (&str, Option<u64>)> {
    rooms
        .iter()
        .filter(|room| room.is_direct && !room.is_closed)
        .filter_map(|room| Some((room.dm_user_id.as_deref()?, room.recency)))
}

#[derive(Clone, Copy, Debug)]
struct Asked {
    at: Duration,
    refused: bool,
}

/// The people of one round, and the account they are asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    account: u32,
    pub people: Vec<String>,
}

/// Times are durations since any fixed moment.
#[derive(Clone, Debug, Default)]
pub struct PresenceWatch {
    asked: BTreeMap<String, Asked>,
    /// Counts the accounts, so that an answer for the previous one is told apart.
    account: u32,
    asking: bool,
    /// Somebody's presence came: the server keeps it.
    kept: bool,
    /// Answers that said nothing, until one did.
    silent: usize,
    last_round: Duration,
}

impl PresenceWatch {
    /// Another account, or none: nothing asked before counts.
    pub fn restart(&mut self) {
        *self = Self {
            account: self.account.wrapping_add(1),
            ..Self::default()
        };
    }

    /// Who to ask for now, or `None` while a round is under way or nobody is due.
    /// `partners` come in the order of [`direct_partners`].
    pub fn next(&mut self, now: Duration, watched: &[&str], partners: &[&str]) -> Option<Round> {
        let futile = self.keeps_none() && now.saturating_sub(self.last_round) < RARELY;
        if self.asking || futile {
            return None;
        }
        let watched_every = WATCHED_EVERY.max(Duration::from_secs(
            watched.len().try_into().unwrap_or(u64::MAX),
        ));
        let wanted =
            watched
                .iter()
                .map(|id| (*id, watched_every))
                .chain(partners.iter().enumerate().map(|(place, id)| {
                    let every = if place < RECENT { RECENT_EVERY } else { RARELY };
                    (*id, every)
                }));
        let mut seen = HashSet::new();
        // `None` sorts first: whoever was never asked for, then the longest wait.
        let mut due: Vec<(Option<Duration>, &str)> = wanted
            .filter(|(id, _)| seen.insert(*id))
            .filter_map(|(id, every)| match self.asked.get(id) {
                None => Some((None, id)),
                Some(asked) => {
                    let every = if asked.refused { RARELY } else { every };
                    (now.saturating_sub(asked.at) >= every).then_some((Some(asked.at), id))
                }
            })
            .collect();
        due.sort_by_key(|(at, _)| *at);
        due.truncate(ROUND);
        if due.is_empty() {
            return None;
        }
        let people: Vec<String> = due.into_iter().map(|(_, id)| id.to_owned()).collect();
        if self.asked.len() + people.len() > MAX_NOTES {
            self.asked
                .retain(|id, asked| seen.contains(id.as_str()) || asked.at + RARELY > now);
        }
        for id in &people {
            let refused = self.refused(id);
            self.asked.insert(id.clone(), Asked { at: now, refused });
        }
        self.asking = true;
        self.last_round = now;
        Some(Round {
            account: self.account,
            people,
        })
    }

    /// The round is over; `refused` are the people the server would not tell about. Answers come
    /// through [`Self::answered`]. Returns whether this is news about somebody.
    pub fn finished(&mut self, round: &Round, refused: &[String]) -> bool {
        if round.account != self.account {
            return false;
        }
        self.asking = false;
        self.silent = self.silent.saturating_add(round.people.len());
        let mut news = false;
        for id in refused {
            if let Some(asked) = self.asked.get_mut(id) {
                news |= !asked.refused;
                asked.refused = true;
            }
        }
        news
    }

    /// A presence arrived, whoever asked for it.
    pub fn answered(&mut self, now: Duration, presence: &UserPresence) {
        self.kept |= tells(presence);
        self.asked.insert(
            presence.user_id.clone(),
            Asked {
                at: now,
                refused: false,
            },
        );
    }

    /// Whether the server would not tell about this person when last asked.
    pub fn refused(&self, user_id: &str) -> bool {
        self.asked.get(user_id).is_some_and(|asked| asked.refused)
    }

    /// The cached presence of this person was dropped.
    pub fn forget(&mut self, user_id: &str) {
        self.asked.remove(user_id);
    }

    fn keeps_none(&self) -> bool {
        !self.kept && self.silent >= SILENT
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn presence(user_id: &str, state: Presence) -> UserPresence {
        UserPresence {
            user_id: user_id.to_owned(),
            state,
            status_msg: None,
            last_active_ago: None,
        }
    }

    fn ids(count: usize) -> Vec<String> {
        (0..count).map(|n| format!("@u{n:03}:x")).collect()
    }

    fn refs(ids: &[String]) -> Vec<&str> {
        ids.iter().map(String::as_str).collect()
    }

    /// One whole round in which the server tells about everybody.
    fn round(
        watch: &mut PresenceWatch,
        now: Duration,
        watched: &[&str],
        partners: &[&str],
    ) -> Vec<String> {
        let Some(round) = watch.next(now, watched, partners) else {
            return Vec::new();
        };
        for id in &round.people {
            watch.answered(now, &presence(id, Presence::Online));
        }
        watch.finished(&round, &[]);
        round.people
    }

    #[test]
    fn a_bare_offline_tells_nothing() {
        let offline = presence("@a:x", Presence::Invisible);
        assert!(!tells(&offline));
        assert!(tells(&presence("@a:x", Presence::Idle)));
        assert!(tells(&UserPresence {
            last_active_ago: Some(5),
            ..offline.clone()
        }));
        assert!(tells(&UserPresence {
            status_msg: Some("On holiday".into()),
            ..offline.clone()
        }));
        assert!(!tells(&UserPresence {
            status_msg: Some(" ".into()),
            ..offline
        }));
    }

    #[test]
    fn partners_of_open_direct_chats_latest_first_and_once() {
        let chat = |partner: Option<&str>, recency| RoomSummary {
            is_direct: true,
            dm_user_id: partner.map(str::to_owned),
            recency,
            ..RoomSummary::default()
        };
        let rooms = [
            chat(Some("@a:x"), Some(1)),
            chat(Some("@b:x"), Some(3)),
            // Everybody left.
            chat(None, Some(9)),
            RoomSummary {
                is_direct: false,
                ..chat(Some("@group:x"), Some(9))
            },
            RoomSummary {
                is_closed: true,
                ..chat(Some("@closed:x"), Some(9))
            },
            chat(Some("@new:x"), None),
            // A second chat with the same person.
            chat(Some("@a:x"), Some(5)),
        ];
        assert_eq!(direct_partners(&rooms), ["@a:x", "@b:x", "@new:x"]);
    }

    #[test]
    fn asks_again_and_sooner_for_people_looked_at() {
        let mut watch = PresenceWatch::default();
        let (watched, partners) = (["@w:x"], ["@w:x", "@p:x"]);
        assert_eq!(
            round(&mut watch, secs(0), &watched, &partners),
            ["@w:x", "@p:x"]
        );
        assert!(round(&mut watch, secs(59), &watched, &partners).is_empty());
        assert_eq!(round(&mut watch, secs(60), &watched, &partners), ["@w:x"]);
        // The panel closed.
        assert_eq!(round(&mut watch, secs(120), &[], &partners), ["@p:x"]);
        assert_eq!(round(&mut watch, secs(180), &[], &partners), ["@w:x"]);
    }

    #[test]
    fn everybody_gets_a_turn_in_rounds() {
        let mut watch = PresenceWatch::default();
        let people = ids(50);
        let mut asked = Vec::new();
        for _ in 0..3 {
            let people = round(&mut watch, secs(0), &refs(&people), &[]);
            assert!(people.len() <= ROUND);
            asked.extend(people);
        }
        assert_eq!(asked, people);
        assert!(round(&mut watch, secs(0), &refs(&people), &[]).is_empty());
    }

    #[test]
    fn at_most_one_question_a_second_for_a_long_list() {
        let mut watch = PresenceWatch::default();
        let people = ids(100);
        while !round(&mut watch, secs(0), &refs(&people), &[]).is_empty() {}
        assert!(round(&mut watch, secs(99), &refs(&people), &[]).is_empty());
        assert_eq!(
            round(&mut watch, secs(100), &refs(&people), &[]).len(),
            ROUND
        );
    }

    #[test]
    fn old_direct_chats_are_asked_for_rarely() {
        let mut watch = PresenceWatch::default();
        let people = ids(RECENT + 1);
        while !round(&mut watch, secs(0), &[], &refs(&people)).is_empty() {}
        let mut again = Vec::new();
        loop {
            let people = round(&mut watch, RECENT_EVERY, &[], &refs(&people));
            if people.is_empty() {
                break;
            }
            again.extend(people);
        }
        assert_eq!(again, people[..RECENT]);
        assert!(round(&mut watch, RARELY, &[], &refs(&people)).contains(&people[RECENT]));
    }

    #[test]
    fn a_refusal_is_not_repeated_every_minute() {
        let mut watch = PresenceWatch::default();
        let asked = watch.next(secs(0), &["@a:x"], &[]).expect("a round");
        assert!(watch.finished(&asked, &["@a:x".to_owned()]));
        assert!(watch.refused("@a:x"));
        assert_eq!(watch.next(secs(60), &["@a:x"], &[]), None);
        let asked = watch.next(RARELY, &["@a:x"], &[]).expect("a round");
        assert!(watch.refused("@a:x"), "until the server says otherwise");
        assert!(!watch.finished(&asked, &["@a:x".to_owned()]), "no news");
        watch.answered(RARELY, &presence("@a:x", Presence::Online));
        assert!(!watch.refused("@a:x"));
    }

    #[test]
    fn a_server_without_presence_is_left_alone() {
        let mut watch = PresenceWatch::default();
        let people = ids(50);
        let silent = |watch: &mut PresenceWatch, now| {
            let round = watch.next(now, &refs(&people), &[])?;
            for id in &round.people {
                watch.answered(now, &presence(id, Presence::Invisible));
            }
            watch.finished(&round, &[]);
            Some(round.people.len())
        };
        assert_eq!(silent(&mut watch, secs(0)), Some(ROUND));
        assert_eq!(silent(&mut watch, secs(1)), None);
        assert_eq!(silent(&mut watch, RARELY), Some(ROUND));
        assert_eq!(silent(&mut watch, RARELY + secs(60)), None);
        // It was turned on, or somebody came online after all.
        watch.answered(RARELY + secs(60), &presence("@z:x", Presence::Online));
        assert_eq!(silent(&mut watch, RARELY + secs(60)), Some(ROUND));
    }

    #[test]
    fn notes_do_not_grow_without_end() {
        let mut watch = PresenceWatch::default();
        let mut now = secs(0);
        for n in 0..MAX_NOTES + 100 {
            now += RECENT_EVERY;
            round(&mut watch, now, &[&format!("@{n}:x")], &[]);
        }
        assert!(watch.asked.len() <= MAX_NOTES);
    }
}
