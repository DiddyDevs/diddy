//! One login, with the first room list on either side of it.
use super::*;
use crate::waiting_room_model::WaitingRoom;
use diddy_spec::{Model, Rule, check};

struct Startup;

#[derive(Clone, Debug, Default)]
struct State {
    restore: Restore,
    logged_in: bool,
    ended: bool,
    listed: bool,
    moves: u64,
    here: Place,
    waiting: WaitingRoom,
    link: bool,
    opened: u8,
}

#[derive(Clone, Debug)]
enum Action {
    Login,
    Rooms,
    MoveHome,
    Rail,
    Room,
    Page,
    Notification,
    Link,
    SignOut,
}

impl Model for Startup {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Rooms];
        if s.ended || s.opened >= 2 {
            return actions;
        }
        if !s.logged_in {
            actions.push(Action::Login);
        } else {
            actions.push(Action::SignOut);
            if s.moves == 0 {
                actions.push(Action::MoveHome);
            }
        }
        if s.waiting.is_idle() {
            actions.push(Action::Notification);
        }
        actions.extend([Action::Rail, Action::Room, Action::Page, Action::Link]);
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Login => {
                s.logged_in = true;
                s.restore.start(
                    Some(SavedPlace {
                        room: Some("!saved".into()),
                        ..Default::default()
                    }),
                    s.moves,
                );
            }
            Action::Rooms => s.listed = true,
            Action::SignOut => {
                s.ended = true;
                s.restore.clear();
                return;
            }
            Action::MoveHome => {
                s.moves += 1;
                s.here = Place::default();
                return;
            }
            Action::Rail => {
                s.here.rail = RailSelection::Inbox;
                return;
            }
            Action::Room => {
                s.here.room = Some("!chosen".into());
                return;
            }
            Action::Page => {
                s.here.page = Some(Page::Explore);
                return;
            }
            Action::Notification => {
                s.waiting.notify_room("!notice".into(), None);
                return;
            }
            Action::Link => {
                s.link = true;
                return;
            }
        }
        // Count grants even if the room has gone and Home remains on screen.
        if s.opened < 2
            && s.restore
                .take(s.listed, s.moves, &s.here, !s.waiting.is_idle(), s.link)
                .is_some()
        {
            s.opened += 1;
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a restore never overrides the user or a notification",
                "□ (opened′ > opened ⇒ home ∧ unmoved ∧ idle ∧ ¬link)",
                |_, before: &State, _: &Action, after: &State| {
                    after.opened == before.opened
                        || (before.here == Place::default()
                            && before.moves == 0
                            && before.waiting.is_idle()
                            && !before.link)
                },
            ),
            Rule::always(
                "a restore happens at most once",
                "□ opened ≤ 1",
                |_, s: &State| s.opened <= 1,
            ),
            Rule::step(
                "only a live session with rooms can restore",
                "□ (opened′ > opened ⇒ loggedIn′ ∧ listed′ ∧ ¬ended′)",
                |_, before: &State, _: &Action, after: &State| {
                    before.opened == after.opened
                        || (after.logged_in && after.listed && !after.ended)
                },
            ),
            Rule::always(
                "an undisturbed login restores with the first list",
                "□ (ready ∧ undisturbed ⇒ opened ≥ 1)",
                |_, s: &State| {
                    !s.logged_in
                        || !s.listed
                        || s.ended
                        || s.moves != 0
                        || s.here != Place::default()
                        || !s.waiting.is_idle()
                        || s.link
                        || s.opened > 0
                },
            ),
        ]
    }
}

#[test]
fn login_and_rooms_in_either_order() {
    check(&Startup);
}
