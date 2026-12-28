//! A list of profiles on screen, in every order in which their answers arrive, the list changes and
//! time passes.

use std::collections::{BTreeSet, VecDeque};

use diddy_spec::{Model, Rule, check};

use super::*;

/// Smaller than the longest list.
const LIMIT: usize = 2;
const USERS: [&str; 4] = ["partner", "a", "b", "c"];
/// What can be on screen.
const LISTS: [&[usize]; 3] = [&[0, 1, 2, 3], &[1], &[2, 3]];
const SCROLLS: u8 = 2;
const WAITS: u8 = 1;

struct Window {
    start: Instant,
}

#[derive(Clone, Debug)]
struct State {
    cache: ProfileCache,
    /// The profiles the window holds.
    have: BTreeSet<&'static str>,
    /// Requests under way.
    coming: VecDeque<&'static str>,
    list: usize,
    /// Something changed, so the window draws again.
    stale: bool,
    later: Duration,
    scrolls: u8,
    waits: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Draw,
    Answer(usize),
    Scroll(usize),
    /// Long enough that nothing counts as just done.
    Wait,
}

fn kept(id: &str) -> bool {
    id == USERS[0]
}

impl Model for Window {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            cache: ProfileCache::new(LIMIT),
            have: BTreeSet::new(),
            coming: VecDeque::new(),
            list: 0,
            stale: true,
            later: Duration::ZERO,
            scrolls: 0,
            waits: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.coming.len()).map(Action::Answer).collect();
        if s.stale {
            actions.push(Action::Draw);
        }
        if s.scrolls < SCROLLS {
            actions.extend(
                (0..LISTS.len())
                    .filter(|&list| list != s.list)
                    .map(Action::Scroll),
            );
        }
        if s.waits < WAITS {
            actions.push(Action::Wait);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Draw | Action::Answer(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let now = self.start + s.later;
        match *action {
            Action::Draw => {
                s.stale = false;
                for &user in LISTS[s.list] {
                    if s.cache.wants(USERS[user], now) {
                        s.coming.push_back(USERS[user]);
                    }
                }
            }
            Action::Answer(index) => {
                let Some(user) = s.coming.remove(index) else {
                    return;
                };
                // A repeated answer redraws nothing.
                s.stale |= s.have.insert(user);
                for victim in s.cache.answered(user, now, kept) {
                    s.have.remove(victim.as_str());
                }
            }
            Action::Scroll(list) => {
                s.scrolls += 1;
                s.list = list;
                s.stale = true;
            }
            Action::Wait => {
                s.waits += 1;
                s.later += PROFILE_TTL;
                s.stale = true;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            // A circle of draws and answers, the endless reloading, breaks this.
            Rule::settled(
                "everything on screen is there and stays",
                "◇□ shown ⊆ have",
                |_, s: &State| LISTS[s.list].iter().all(|&u| s.have.contains(USERS[u])),
            ),
            Rule::step(
                "a kept profile is never dropped",
                "□ (kept ∈ have ⇒ kept ∈ have′)",
                |_, s: &State, _, after: &State| {
                    !s.have.contains(USERS[0]) || after.have.contains(USERS[0])
                },
            ),
            Rule::step(
                "an answer leaves no more than the limit and those on screen",
                "□ (answer ⇒ |have′ ∖ kept ∖ shown′| ≤ limit)",
                |_, _, action: &Action, after: &State| {
                    !matches!(action, Action::Answer(_))
                        || after
                            .have
                            .iter()
                            .filter(|id| !kept(id) && !after.cache.shown.contains_key(**id))
                            .count()
                            <= LIMIT
                },
            ),
            Rule::possible(
                "the cache drops something",
                "∃◇ dropped ≠ ∅",
                |_, s: &State| !s.cache.dropped.is_empty(),
            ),
        ]
    }
}

#[test]
fn a_list_longer_than_the_cache_stops_asking() {
    check(&Window {
        start: Instant::now(),
    });
}
