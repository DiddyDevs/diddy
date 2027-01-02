//! A login and the one a switch of accounts brings, with the file read and the lists arriving in
//! any order.
use super::*;
use crate::waiting_room_model::WaitingRoom;
use diddy_spec::{Model, Rule, check};

struct Startup;

/// The saved room and its space.
const ROOM: &str = "!saved";
const SPACE: &str = "!space";
/// A room that is listed from the start, and the saved one of the account left.
const OTHER: &str = "!other";

#[derive(Clone, Debug, Default)]
struct State {
    restore: Restore,
    logged_in: bool,
    switched: bool,
    /// Signed out or expired.
    ended: bool,
    /// The read of the account left, still under way.
    stale_read: Option<u64>,
    read: Option<u64>,
    answered: bool,
    /// The first part of the lists: the saved space, another room, not the saved one.
    part: bool,
    /// The saved room has arrived.
    there: bool,
    closed: bool,
    whole: bool,
    moves: u64,
    /// `moves` when the account on screen showed up.
    at_login: u64,
    here: Place,
    waiting: WaitingRoom,
    link: bool,
    opened: u8,
    /// What the latest restore opened.
    place: Option<Place>,
}

#[derive(Clone, Debug)]
enum Action {
    Login,
    Read,
    StaleRead,
    Part,
    Room,
    Close,
    Whole,
    SwitchAccount,
    MoveHome,
    Rail,
    OpenRoom,
    Page,
    Notification,
    Link,
    SignOut,
    Expire,
}

fn saved(room: &str, space: Option<&str>) -> SavedPlace {
    SavedPlace {
        space: space.map(str::to_owned),
        room: Some(room.to_owned()),
        lobby: None,
    }
}

impl Startup {
    fn try_restore(s: &mut State) {
        let mut rooms = Vec::new();
        let mut spaces = Vec::new();
        if s.part || s.there {
            spaces.push(SpaceSummary {
                id: SPACE.into(),
                name: String::new(),
                avatar_url: None,
                topic: None,
                parent_ids: Vec::new(),
                children: vec![ROOM.into()],
            });
            rooms.push(RoomSummary {
                id: OTHER.into(),
                ..Default::default()
            });
        }
        if s.there {
            rooms.push(RoomSummary {
                id: ROOM.into(),
                is_closed: s.closed,
                parent_space_ids: vec![SPACE.into()],
                ..Default::default()
            });
        }
        let listing = Listing {
            rooms: &rooms,
            spaces: &spaces,
            whole: s.whole,
        };
        let waiting = !s.waiting.is_idle();
        let place = s
            .restore
            .take(listing, s.moves, &s.here, waiting, s.link, false);
        if let Some(place) = place {
            s.opened += 1;
            s.place = Some(place);
        }
    }
}

impl Model for Startup {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !s.logged_in {
            actions.push(Action::Login);
        }
        if s.read.is_some() && !s.answered {
            actions.push(Action::Read);
        }
        if s.stale_read.is_some() {
            actions.push(Action::StaleRead);
        }
        if !s.part && !s.there && !s.whole {
            actions.push(Action::Part);
        }
        if !s.there && !s.whole {
            actions.push(Action::Room);
        }
        if s.there && !s.closed {
            actions.push(Action::Close);
        }
        if !s.whole {
            actions.push(Action::Whole);
        }
        if s.ended || !s.logged_in {
            return actions;
        }
        if !s.switched {
            actions.push(Action::SwitchAccount);
        }
        actions.extend([Action::SignOut, Action::Expire]);
        if s.moves == 0 {
            actions.push(Action::MoveHome);
        }
        if s.waiting.is_idle() {
            actions.push(Action::Notification);
        }
        actions.extend([Action::Rail, Action::OpenRoom, Action::Page, Action::Link]);
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Login => {
                s.logged_in = true;
                s.at_login = s.moves;
                s.read = Some(s.restore.start(s.moves));
            }
            Action::Read => {
                s.answered = true;
                if let Some(turn) = s.read {
                    s.restore.loaded(turn, Some(saved(ROOM, Some(SPACE))));
                }
            }
            Action::StaleRead => {
                if let Some(turn) = s.stale_read.take() {
                    s.restore.loaded(turn, Some(saved(OTHER, None)));
                }
            }
            Action::Part => s.part = true,
            Action::Room => s.there = true,
            Action::Close => s.closed = true,
            Action::Whole => s.whole = true,
            Action::SwitchAccount => {
                s.switched = true;
                s.stale_read = s.read.filter(|_| !s.answered);
                s.restore.clear();
                (s.part, s.there, s.closed, s.whole) = (false, false, false, false);
                (s.here, s.opened, s.place) = (Place::default(), 0, None);
                s.waiting.left();
                s.link = false;
                s.answered = false;
                s.at_login = s.moves;
                s.read = Some(s.restore.start(s.moves));
            }
            Action::SignOut | Action::Expire => {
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
            Action::OpenRoom => {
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
        // Again after a second time, or a second grant would not show.
        Self::try_restore(s);
        Self::try_restore(s);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a restore never overrides the user or a notification",
                "□ (opened′ > opened ⇒ home ∧ unmoved ∧ idle ∧ ¬link)",
                |_, before: &State, _: &Action, after: &State| {
                    after.opened <= before.opened
                        || (before.here == Place::default()
                            && before.moves == before.at_login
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
                "only a live session that has read its place restores",
                "□ (opened′ > opened ⇒ loggedIn′ ∧ read′ ∧ ¬ended′)",
                |_, before: &State, _: &Action, after: &State| {
                    after.opened <= before.opened
                        || (after.logged_in && after.answered && !after.ended)
                },
            ),
            Rule::step(
                "a closed chat falls back to its space",
                "□ (opened′ > opened ∧ closed ⇒ place′.room = ∅)",
                |_, before: &State, _: &Action, after: &State| {
                    after.opened <= before.opened
                        || !after.closed
                        || after.place.as_ref().is_some_and(|place| {
                            place.rail == RailSelection::Space(SPACE.into()) && place.room.is_none()
                        })
                },
            ),
            Rule::step(
                "nothing else is opened while the saved room may still arrive",
                "□ (opened′ > opened ⇒ place′.room = saved ∨ closed′ ∨ whole′)",
                |_, before: &State, _: &Action, after: &State| {
                    after.opened <= before.opened
                        || after.whole
                        || after.closed
                        || after
                            .place
                            .as_ref()
                            .is_some_and(|place| place.room.as_deref() == Some(ROOM))
                },
            ),
            Rule::always(
                "a read for the account left opens nothing",
                "□ place.room ≠ other",
                |_, s: &State| {
                    s.place
                        .as_ref()
                        .is_none_or(|place| place.room.as_deref() != Some(OTHER))
                },
            ),
            Rule::always(
                "an undisturbed login restores once its room is listed or nothing more comes",
                "□ (read ∧ (there ∨ whole ∧ part) ∧ undisturbed ⇒ opened ≥ 1)",
                |_, s: &State| {
                    !s.answered
                        || !(s.there || s.whole && s.part)
                        || s.ended
                        || s.moves != s.at_login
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
fn login_read_and_lists_in_any_order() {
    check(&Startup);
}
