//! "Jump to Unread" while its pages come in, with the other ways to move
//! through a timeline clicked and new messages arriving in any order.

use diddy_spec::{Model, Rule, check};

use super::*;

struct Reading;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Newest,
    Message,
    Marker,
}

#[derive(Clone, Debug)]
struct State {
    jump: UnreadJump,
    view: Place,
    /// Where the user asked to go last.
    wanted: Place,
    loading: bool,
    pages: u8,
    /// A page brought the marker.
    marker: bool,
    older: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    JumpToUnread,
    JumpToLatest,
    OpenLink,
    MarkAllRead,
    NewMessage,
    Page { marker: bool, older: bool },
}

impl State {
    /// As the view does after a click and after every page.
    fn go_on(&mut self) {
        match self.jump.step(self.marker.then_some(0), self.older) {
            Step::Reveal(_) => self.view = Place::Marker,
            Step::Load => self.loading = true,
            Step::Rest => {}
        }
    }

    fn go(&mut self, place: Place) {
        self.jump.give_up();
        self.view = place;
    }
}

impl Model for Reading {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            jump: UnreadJump::default(),
            view: Place::Newest,
            wanted: Place::Newest,
            loading: false,
            pages: 0,
            marker: false,
            older: true,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![
            Action::JumpToUnread,
            Action::JumpToLatest,
            Action::OpenLink,
            Action::MarkAllRead,
            Action::NewMessage,
        ];
        if s.loading {
            actions.push(Action::Page {
                marker: true,
                older: true,
            });
            actions.push(Action::Page {
                marker: false,
                older: false,
            });
            if s.pages < 2 {
                actions.push(Action::Page {
                    marker: false,
                    older: true,
                });
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Page { .. })
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::JumpToUnread => {
                s.wanted = Place::Marker;
                s.jump.ask();
                s.go_on();
            }
            Action::JumpToLatest => {
                s.wanted = Place::Newest;
                s.go(Place::Newest);
            }
            Action::OpenLink => {
                s.wanted = Place::Message;
                s.go(Place::Message);
            }
            // The chip leaves the view where it is.
            Action::MarkAllRead => {
                s.wanted = s.view;
                s.jump.give_up();
            }
            // It only follows from the end.
            Action::NewMessage => {
                if s.view == Place::Newest && s.jump.lets_follow() {
                    s.go(Place::Newest);
                }
            }
            Action::Page { marker, older } => {
                s.loading = false;
                s.pages = (s.pages + 1).min(2);
                s.marker |= marker;
                s.older &= older;
                s.go_on();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a later click wins over the jump to unread",
                "□ (view′ = marker ∧ view ≠ marker ⇒ wanted′ = marker)",
                |_, before: &State, _, after: &State| {
                    after.view != Place::Marker
                        || before.view == Place::Marker
                        || after.wanted == Place::Marker
                },
            ),
            Rule::settled(
                "the jump to unread gets to a marker that loads",
                "◇□ (wanted = marker ∧ loaded ⇒ view = marker)",
                |_, s: &State| s.wanted != Place::Marker || !s.marker || s.view == Place::Marker,
            ),
        ]
    }
}

#[test]
fn jumping_while_pages_load() {
    check(&Reading);
}
