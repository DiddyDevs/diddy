//! A room is opened, left and opened again, at its newest messages or at an event, while answers
//! arrive or fail in every order: it never stays empty without a word. Reading on from an event
//! gets to the newest messages without skipping any.

use std::collections::BTreeSet;

use diddy_spec::{Model, Rule, check};

use super::*;

/// How often the user opens or leaves the room, how often requests fail, how many pages of history
/// there are.
const CLICKS: u8 = 3;
const FAILURES: u8 = 2;
const PAGES: u8 = 2;

struct Room;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Asked {
    Live(u64),
    Around(u64),
    Older(u64),
    Newer(u64),
}

#[derive(Clone, Debug)]
struct State {
    loading: Loading,
    /// Requests the core has yet to answer.
    asked: BTreeSet<Asked>,
    /// The newest request to show the room: the core answers no older one.
    newest: u64,
    /// The messages of the room that the core sends: those around an event (`true`), the newest
    /// ones, or none yet.
    sends: Option<bool>,
    /// Pages of history it has loaded. None of them has a message to show, as in a room of
    /// hidden updates.
    pages: u8,
    rows: usize,
    clicks: u8,
    failures: u8,
    /// An answer to an earlier visit changed what is shown.
    mixed_up: bool,
    /// The last jump failed, and the user has not gone elsewhere since.
    jump_failed: bool,
    /// The user is at the end of what shows.
    at_end: bool,
    /// The page before the newest message has come. There is one more to come.
    paged: bool,
    /// Reading on got to the live timeline.
    went_live: bool,
    /// The live timeline took over from one around an event that the user had not read to its
    /// end.
    skipped: bool,
}

#[derive(Clone, Debug)]
enum Action {
    Open {
        at_event: bool,
        kept: bool,
    },
    Leave,
    Answer {
        to: Asked,
        ok: bool,
    },
    /// The answer to [`Asked::Around`] where the message is among the newest ones: these come.
    HasEvent(u64),
    /// The answer to [`Asked::Newer`]: a page of newer messages, with the newest one of the room
    /// (`end`) or not. The last one may bring no `rows`.
    Newer {
        id: u64,
        end: bool,
        rows: bool,
    },
    ScrollToEnd,
    /// "Try again", or the connection is back.
    Again,
}

impl State {
    fn open_live(&mut self, kept: bool) {
        let visit = self.loading.open(kept).0;
        self.newest = visit;
        self.asked.insert(Asked::Live(visit));
    }

    /// The core shows the room for a request, unless a newer one came meanwhile.
    fn send(&mut self, id: u64, around: bool) {
        if id == self.newest {
            self.loading.snapshot(around);
            (self.rows, self.pages, self.sends) = (0, 0, Some(around));
            // The newest messages are shown at their end, those around an event at the event.
            (self.at_end, self.paged) = (!around, false);
        }
    }

    /// What the view does when the user is near the end.
    fn newer(&mut self) {
        if let Some(visit) = self.loading.start_newer() {
            self.asked.insert(Asked::Newer(visit.0));
        }
    }

    /// What the view does at the end of the messages.
    fn go_live_at_end(&mut self) {
        if self.loading.goes_live(self.at_end) {
            self.skipped |= !self.at_end;
            self.went_live = true;
            self.open_live(true);
        }
    }

    /// What the view does after every change.
    fn fill(&mut self) {
        if let Some(visit) = self.loading.fill(self.rows) {
            self.asked.insert(Asked::Older(visit.0));
        }
    }

    fn follow(&mut self, again: Again) {
        match again {
            Again::Nothing => {}
            Again::Open => self.open_live(false),
            Again::Older => self.fill(),
            Again::Newer => self.newer(),
        }
    }

    fn is_open(&self) -> bool {
        self.loading.stage != Stage::Closed
    }
}

impl Model for Room {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            loading: Loading::default(),
            asked: BTreeSet::new(),
            newest: 0,
            sends: None,
            pages: 0,
            rows: 0,
            clicks: 0,
            failures: 0,
            mixed_up: false,
            jump_failed: false,
            at_end: false,
            paged: false,
            went_live: false,
            skipped: false,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for &to in &state.asked {
            if let Asked::Newer(id) = to {
                if state.paged {
                    for rows in [false, true] {
                        actions.push(Action::Newer {
                            id,
                            end: true,
                            rows,
                        });
                    }
                } else {
                    actions.push(Action::Newer {
                        id,
                        end: false,
                        rows: true,
                    });
                }
            } else {
                actions.push(Action::Answer { to, ok: true });
            }
            if state.failures < FAILURES {
                actions.push(Action::Answer { to, ok: false });
            }
            if let Asked::Around(id) = to {
                actions.push(Action::HasEvent(id));
            }
        }
        if state.loading.is_open() && state.loading.is_around() && !state.at_end {
            actions.push(Action::ScrollToEnd);
        }
        if state.clicks < CLICKS {
            for at_event in [false, true] {
                actions.push(Action::Open {
                    at_event,
                    kept: false,
                });
            }
            actions.push(Action::Open {
                at_event: false,
                kept: true,
            });
            actions.push(Action::Leave);
            actions.push(Action::Again);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Answer { .. } | Action::HasEvent(_) | Action::Newer { .. }
        )
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match action {
            Action::Open { at_event, kept } => {
                state.clicks += 1;
                state.jump_failed = false;
                // A jump within the open room leaves everything else as it is.
                if !(*at_event && state.is_open()) {
                    state.loading.close();
                    state.rows = usize::from(*kept);
                    state.sends = None;
                }
                if *at_event {
                    let visit = state.loading.open_around().0;
                    state.newest = visit;
                    state.asked.insert(Asked::Around(visit));
                } else {
                    state.open_live(*kept);
                }
            }
            Action::Leave => {
                state.clicks += 1;
                state.loading.close();
                state.jump_failed = false;
                (state.rows, state.newest, state.sends) = (0, 0, None);
            }
            Action::Again => {
                state.clicks += 1;
                let again = state.loading.again();
                state.follow(again);
            }
            Action::HasEvent(id) => {
                state.asked.remove(&Asked::Around(*id));
                state.send(*id, false);
            }
            Action::ScrollToEnd => {
                state.at_end = true;
                state.loading.scrolled();
                state.newer();
                state.go_live_at_end();
            }
            Action::Newer { id, end, rows } => {
                state.asked.remove(&Asked::Newer(*id));
                let before = state.loading.clone();
                let current = Visit(*id) == before.visit;
                if state.loading.newer_done(Visit(*id), Ok(*end)) {
                    // The view holds the rows on screen: new ones are below.
                    state.at_end &= !*rows;
                    state.paged = true;
                    if *end {
                        state.go_live_at_end();
                    }
                }
                state.mixed_up |= !current && state.loading != before;
            }
            Action::Answer { to, ok } => {
                state.asked.remove(to);
                state.failures += u8::from(!ok);
                let before = state.loading.clone();
                let (Asked::Live(id) | Asked::Around(id) | Asked::Older(id) | Asked::Newer(id)) =
                    *to;
                let current = Visit(id) == before.visit;
                match to {
                    Asked::Live(id) if *ok => state.send(*id, false),
                    Asked::Around(id) if *ok => state.send(*id, true),
                    Asked::Live(id) => {
                        state.loading.open_failed(Visit(*id), "offline".to_owned());
                    }
                    Asked::Around(id) => {
                        let jump = MissedJump {
                            event_id: "$event".to_owned(),
                            why: "offline".to_owned(),
                        };
                        let again = state.loading.around_failed(Visit(*id), jump);
                        state.jump_failed |= current;
                        state.follow(again);
                    }
                    // Only failures come this way, see [`Action::Newer`].
                    Asked::Newer(id) => {
                        state.loading.newer_done(Visit(*id), Err(()));
                    }
                    Asked::Older(id) => {
                        let result = if *ok {
                            // Of the timeline that was asked, not of the one on screen now.
                            let start = !current || state.pages + 1 >= PAGES;
                            Ok(start)
                        } else {
                            Err(())
                        };
                        if state.loading.older_done(Visit(*id), result) && *ok {
                            state.pages += 1;
                        }
                    }
                }
                state.mixed_up |=
                    !current && *ok && matches!(to, Asked::Older(_)) && state.loading != before;
            }
        }
        if state.is_open() {
            state.fill();
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "placeholders only show while an answer is due",
                "□ (body = Placeholders ⇒ asked(visit))",
                |_, s: &State| {
                    let id = s.loading.visit.0;
                    s.loading.body(s.rows > 0) != Body::Placeholders
                        || [Asked::Live(id), Asked::Around(id), Asked::Older(id)]
                            .iter()
                            .any(|to| s.asked.contains(to))
                },
            ),
            Rule::always(
                "a room without messages is only empty when its start is loaded",
                "□ (open ∧ rows = 0 ∧ body = Rows ⇒ reached_start)",
                |_, s: &State| {
                    !s.is_open()
                        || s.rows > 0
                        || s.loading.body(false) != Body::Rows
                        || s.loading.reached_start()
                },
            ),
            Rule::settled(
                "the room shows its messages in the end, or that they did not come",
                "◇□ (open ⇒ sends ∧ takes_changes ∨ failure ≠ ∅)",
                |_, s: &State| {
                    !s.is_open()
                        || (s.sends.is_some() && s.loading.takes_changes())
                        || s.loading.failure().is_some()
                },
            ),
            Rule::always(
                "the room counts as showing its newest messages exactly when it does",
                "□ (is_open ⇒ (around ⇔ sends = around))",
                |_, s: &State| !s.loading.is_open() || s.sends == Some(s.loading.is_around()),
            ),
            Rule::always(
                "an answer to an earlier visit changes nothing",
                "□ ¬mixed_up",
                |_, s: &State| !s.mixed_up,
            ),
            Rule::always(
                "a jump that failed is told until the user goes on",
                "□ (jump_failed ⇔ missed ≠ ∅)",
                |_, s: &State| s.jump_failed == s.loading.missed().is_some(),
            ),
            Rule::always(
                "a timeline around an event only becomes the live one at its end or when asked for",
                "□ ¬skipped",
                |_, s: &State| !s.skipped,
            ),
            Rule::possible(
                "reading on from an event gets to the newest messages",
                "∃◇ went_live",
                |_, s: &State| s.went_live,
            ),
            Rule::possible(
                "a room that failed shows its start after trying again",
                "∃◇ (failures > 0 ∧ clicks > 1 ∧ reached_start)",
                |_, s: &State| s.failures > 0 && s.clicks > 1 && s.loading.reached_start(),
            ),
        ]
    }
}

#[test]
fn a_room_never_stays_empty_without_a_word() {
    check(&Room);
}
