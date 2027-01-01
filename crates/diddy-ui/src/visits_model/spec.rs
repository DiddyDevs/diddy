//! Back and forward, in every order with going places, leaving a room, joining
//! it again and signing out.

use diddy_spec::{Model, Rule, check};

use super::*;

const SPACE: &str = "!space";
/// How often the user goes somewhere by themselves.
const VISITS: u8 = 4;

struct History;

#[derive(Clone, Debug)]
struct State {
    visits: Visits,
    /// Whether the user has left `!b`.
    left: bool,
    visited: u8,
    signed_out: bool,
    stepped: bool,
    /// A step led to a room that was gone.
    astray: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Visit(usize),
    Back,
    Forward,
    Leave,
    JoinAgain,
    SignOut,
}

fn places() -> [Place; 3] {
    let room = |id: &str| Place {
        room: Some(id.to_owned()),
        ..Default::default()
    };
    let lobby = Place {
        rail: RailSelection::Space(SPACE.to_owned()),
        room: None,
        page: Some(Page::Lobby(SPACE.to_owned())),
    };
    [room("!a"), room("!b"), lobby]
}

fn reachable(left: bool) -> impl Fn(&Place) -> bool {
    let ids: &[&str] = if left { &["!a"] } else { &["!a", "!b"] };
    let rooms: Vec<RoomSummary> = ids
        .iter()
        .map(|id| RoomSummary {
            id: (*id).to_owned(),
            ..Default::default()
        })
        .collect();
    let spaces = [SpaceSummary {
        id: SPACE.to_owned(),
        name: String::new(),
        avatar_url: None,
        topic: None,
        parent_ids: Vec::new(),
        children: Vec::new(),
    }];
    move |place| place.is_reachable(&rooms, &spaces)
}

/// Takes a step on a copy, from where the history is.
fn would_go(visits: &Visits, direction: Direction, left: bool) -> Option<Place> {
    let mut visits = visits.clone();
    let here = visits.now.clone();
    visits.step(direction, &here, reachable(left))
}

fn take(s: &mut State, direction: Direction) {
    let here = s.visits.now.clone();
    let reachable = reachable(s.left);
    if let Some(place) = s.visits.step(direction, &here, &reachable) {
        s.stepped = true;
        s.astray |= !reachable(&place);
    }
}

impl Model for History {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            visits: Visits::default(),
            left: false,
            visited: 0,
            signed_out: false,
            stepped: false,
            astray: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Back, Action::Forward];
        if s.visited < VISITS {
            let there = reachable(s.left);
            let places = places();
            actions.extend(
                (0..places.len())
                    .filter(|&i| there(&places[i]))
                    .map(Action::Visit),
            );
        }
        actions.push(if s.left {
            Action::JoinAgain
        } else {
            Action::Leave
        });
        if !s.signed_out {
            actions.push(Action::SignOut);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Visit(i) => {
                s.visited += 1;
                s.visits.visited(places()[i].clone());
            }
            Action::Back => take(s, Direction::Back),
            Action::Forward => take(s, Direction::Forward),
            Action::Leave => s.left = true,
            Action::JoinAgain => s.left = false,
            Action::SignOut => {
                s.signed_out = true;
                s.visits.clear();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a step never opens a room that is gone",
                "□ ¬astray",
                |_, s: &State| !s.astray,
            ),
            Rule::step(
                "forward leads to where back came from",
                "□ (back ∧ now′ ≠ now ∧ there(now) ⇒ forward(now′) = now)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Back)
                        || after.visits.now == before.visits.now
                        || !reachable(before.left)(&before.visits.now)
                        || would_go(&after.visits, Direction::Forward, after.left)
                            == Some(before.visits.now.clone())
                },
            ),
            Rule::step(
                "a new visit leaves nothing to go forward to",
                "□ (visit ∧ now′ ≠ now ⇒ forward′ = ∅)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Visit(_))
                        || after.visits.now == before.visits.now
                        || would_go(&after.visits, Direction::Forward, after.left).is_none()
                },
            ),
            Rule::step(
                "nothing is left after signing out",
                "□ (sign out ⇒ back′ = forward′ = recent′ = ∅)",
                |_, _, action: &Action, after: &State| {
                    !matches!(action, Action::SignOut)
                        || (would_go(&after.visits, Direction::Back, after.left).is_none()
                            && would_go(&after.visits, Direction::Forward, after.left).is_none()
                            && after.visits.recent_rooms().is_empty())
                },
            ),
            Rule::possible(
                "the user goes back or forward",
                "∃◇ stepped",
                |_, s: &State| s.stepped,
            ),
        ]
    }
}

#[test]
fn back_and_forward_keep_their_order() {
    check(&History);
}
