//! What the server has already said about the rooms below each joined space.
//!
//! Only `/hierarchy` tells of a room below a space that the user is not in, a
//! Diddy room among them. Asking it for every space at every start took
//! hundreds of requests on an account with many spaces. The `m.space.child`
//! events are in the local store, so the server is only asked about a space
//! with a child the user is not in and no earlier answer covers.
//!
//! Pure; the service reads the store, asks and saves (`service/space_survey.rs`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// An answer is asked for again after this long: a room can be renamed into a
/// Diddy room, or opened to the user, without the space's children changing.
pub const MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

/// A child added this recently that the server does not list is asked about
/// again: the server may not have the room yet (its cache, federation).
pub const SETTLING_MS: u64 = 60 * 60 * 1000;

/// A child of a space that the user is not in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenChild {
    pub id: String,
    /// When its `m.space.child` was sent, in milliseconds.
    pub sent: u64,
    /// An invite can make a room visible that the server did not list before.
    pub invited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Covered {
    sent: u64,
    invited: bool,
}

impl Covered {
    fn of(child: &OpenChild) -> Self {
        Self {
            sent: child.sent,
            invited: child.invited,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Answer {
    at: u64,
    /// The children it speaks for.
    children: BTreeMap<String, Covered>,
    /// The Diddy rooms it listed that the user was not in.
    diddy: Vec<String>,
}

/// The remembered answers, by space.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceSurvey {
    spaces: BTreeMap<String, Answer>,
}

impl SpaceSurvey {
    /// The answer for `space`, if it still speaks for all of `open`.
    fn answer(&self, space: &str, open: &[OpenChild], now: u64) -> Option<&Answer> {
        self.spaces.get(space).filter(|answer| {
            now.abs_diff(answer.at) < MAX_AGE_MS
                && open
                    .iter()
                    .all(|child| answer.children.get(&child.id) == Some(&Covered::of(child)))
        })
    }

    /// Whether the server has to be asked about `space`, whose children the
    /// user is not in are `open`. `wanted` says whether a Diddy room it listed
    /// still matters to the caller: then it is asked again, so that nothing is
    /// done on an old answer.
    pub fn must_ask(
        &self,
        space: &str,
        open: &[OpenChild],
        wanted: impl Fn(&str) -> bool,
        now: u64,
    ) -> bool {
        let answer = self.answer(space, open, now);
        !open.is_empty() && answer.is_none_or(|answer| answer.diddy.iter().any(|id| wanted(id)))
    }

    /// Whether the server is known to list a Diddy room below `space`. Only
    /// ever a reason to make none; that there is none is always asked.
    pub fn lists_diddy_room(&self, space: &str, open: &[OpenChild], now: u64) -> bool {
        self.answer(space, open, now)
            .is_some_and(|answer| !answer.diddy.is_empty())
    }

    /// Keeps what the server said about `space`. `asked` is what the children
    /// were before the request: one added while it ran is not covered. `listed`
    /// is every room of the answer, `diddy` those of them that are Diddy rooms
    /// the user is not in.
    pub fn answered(
        &mut self,
        space: &str,
        asked: &[OpenChild],
        listed: impl Fn(&str) -> bool,
        diddy: Vec<String>,
        now: u64,
    ) {
        let children = asked
            .iter()
            .filter(|child| listed(&child.id) || now.saturating_sub(child.sent) >= SETTLING_MS)
            .map(|child| (child.id.clone(), Covered::of(child)))
            .collect();
        self.spaces.insert(
            space.to_owned(),
            Answer {
                at: now,
                children,
                diddy,
            },
        );
    }

    /// Forgets the spaces the user is not in any more. Whether it did.
    pub fn retain(&mut self, joined: impl Fn(&str) -> bool) -> bool {
        let before = self.spaces.len();
        self.spaces.retain(|space, _| joined(space));
        self.spaces.len() != before
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 10 * MAX_AGE_MS;

    fn child(id: &str) -> OpenChild {
        OpenChild {
            id: id.into(),
            sent: 1,
            invited: false,
        }
    }

    fn told(listed: &[&str], diddy: &[&str]) -> SpaceSurvey {
        let mut survey = SpaceSurvey::default();
        let asked: Vec<OpenChild> = listed.iter().map(|id| child(id)).collect();
        let diddy = diddy.iter().map(|id| (*id).to_owned()).collect();
        survey.answered("!s", &asked, |_| true, diddy, NOW);
        survey
    }

    /// The requests that many starts of an account with many spaces make.
    #[test]
    fn a_space_is_asked_about_once_however_often_it_is_looked_at() {
        let mut survey = SpaceSurvey::default();
        let spaces: Vec<String> = (0..100).map(|i| format!("!s{i}")).collect();
        let open = [child("!a"), child("!b")];
        let mut requests = 0;
        for start in 0..5 {
            for space in &spaces {
                let now = NOW + start;
                if survey.must_ask(space, &open, |_| true, now) {
                    requests += 1;
                    survey.answered(space, &open, |_| true, Vec::new(), now);
                }
            }
        }
        assert_eq!(requests, 100);
    }

    #[test]
    fn a_space_the_user_is_in_all_of_is_never_asked_about() {
        assert!(!SpaceSurvey::default().must_ask("!s", &[], |_| true, NOW));
    }

    #[test]
    fn a_new_or_changed_child_is_asked_about() {
        let survey = told(&["!a"], &[]);
        let ask = |open: &[OpenChild]| survey.must_ask("!s", open, |_| true, NOW);
        assert!(!ask(&[child("!a")]));
        assert!(ask(&[child("!a"), child("!b")]));
        assert!(ask(&[OpenChild {
            sent: 2,
            ..child("!a")
        }]));
        assert!(ask(&[OpenChild {
            invited: true,
            ..child("!a")
        }]));
        assert!(survey.must_ask("!other", &[child("!a")], |_| true, NOW));
    }

    #[test]
    fn an_answer_is_good_for_a_day() {
        let survey = told(&["!a"], &[]);
        let ask = |now| survey.must_ask("!s", &[child("!a")], |_| true, now);
        assert!(!ask(NOW + MAX_AGE_MS - 1));
        assert!(ask(NOW + MAX_AGE_MS));
        // A clock that went back does not keep it for good.
        assert!(ask(NOW - MAX_AGE_MS));
    }

    #[test]
    fn a_diddy_room_that_still_matters_is_asked_about_again() {
        let survey = told(&["!a"], &["!a"]);
        assert!(survey.must_ask("!s", &[child("!a")], |id| id == "!a", NOW));
        assert!(!survey.must_ask("!s", &[child("!a")], |_| false, NOW));
        assert!(survey.lists_diddy_room("!s", &[child("!a")], NOW));
        assert!(!told(&["!a"], &[]).lists_diddy_room("!s", &[child("!a")], NOW));
    }

    #[test]
    fn a_child_the_server_does_not_list_yet_is_asked_about_again() {
        let mut survey = SpaceSurvey::default();
        let new = OpenChild {
            sent: NOW - SETTLING_MS + 1,
            ..child("!new")
        };
        let asked = [child("!old"), new.clone()];
        survey.answered("!s", &asked, |_| false, Vec::new(), NOW);
        assert!(!survey.must_ask("!s", &asked[..1], |_| true, NOW));
        assert!(survey.must_ask("!s", &asked, |_| true, NOW));
        survey.answered("!s", &asked, |_| false, Vec::new(), NOW + 1);
        assert!(!survey.must_ask("!s", &asked, |_| true, NOW + 1));
    }

    #[test]
    fn left_spaces_are_forgotten_and_answers_survive_a_restart() {
        let mut survey = told(&["!a"], &["!a"]);
        let saved = serde_json::to_vec(&survey).unwrap();
        assert_eq!(
            serde_json::from_slice::<SpaceSurvey>(&saved).unwrap(),
            survey
        );
        assert!(!survey.retain(|_| true));
        assert!(survey.retain(|_| false));
        assert_eq!(survey, SpaceSurvey::default());
    }
}
