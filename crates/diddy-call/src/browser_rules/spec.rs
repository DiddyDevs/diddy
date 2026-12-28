//! The page receives what we want and nothing else, in every order in which a camera comes, goes
//! and stops being encrypted, the page reports that, and somebody looks or looks away.

use diddy_spec::{Model, Rule, check};

use super::*;

const LINK: LinkId = LinkId(1);
const CHANGES: u8 = 5;

struct Camera;

#[derive(Clone, Debug)]
struct State {
    links: Links,
    /// The camera at the media server, and whether it is encrypted. It keeps its name when it
    /// comes back, as after a lost connection.
    there: Option<bool>,
    /// The same as last reported.
    reported: Option<bool>,
    demand: Demand,
    /// What the page was last asked for.
    asked: Option<Quality>,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Camera(Option<bool>),
    Want(Demand),
    Report,
}

impl State {
    fn take(&mut self, asks: Vec<Ask>) {
        for ask in asks {
            self.asked = ask.quality;
        }
    }
}

impl Model for Camera {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut links = Links::default();
        links.open(LINK, true);
        State {
            links,
            there: None,
            reported: None,
            demand: first_demand(StreamKind::Camera),
            asked: None,
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.there != s.reported {
            actions.push(Action::Report);
        }
        if s.changes < CHANGES {
            let cameras = [None, Some(false), Some(true)].into_iter();
            actions.extend(cameras.filter(|it| *it != s.there).map(Action::Camera));
            let demands = [Demand::Off, Demand::Paused, Demand::Full].into_iter();
            actions.extend(demands.filter(|it| *it != s.demand).map(Action::Want));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Report)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Camera(there) => {
                s.changes += 1;
                s.there = there;
            }
            Action::Want(demand) => {
                s.changes += 1;
                s.demand = demand;
                let asks = s.links.set_demand("mia", StreamKind::Camera, demand);
                s.take(asks);
            }
            Action::Report => {
                s.reported = s.there;
                let camera = s
                    .there
                    .map(|it| (Kind::Camera, "TR_1".to_owned(), false, it));
                let report = Report::Room {
                    link: LINK.0,
                    people: vec![("mia".to_owned(), camera.into_iter().collect())],
                };
                if let Some((_, _, asks)) = s.links.report(report) {
                    s.take(asks);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "nothing is received that is not encrypted",
                "□ (reported = clear ⇒ asked = nothing)",
                |_, s: &State| s.reported != Some(false) || s.asked.is_none(),
            ),
            Rule::settled(
                "the page receives what is wanted",
                "◇□ (asked = (demand if there ∧ encrypted, else nothing))",
                |_, s: &State| {
                    let wanted = s.there == Some(true) && s.demand != Demand::Off;
                    s.asked == wanted.then(|| quality(StreamKind::Camera, s.demand))
                },
            ),
            Rule::possible(
                "a camera that went away is received again",
                "∃◇ (gone before ∧ asked ≠ nothing)",
                |_, s: &State| s.changes == CHANGES && s.asked.is_some_and(|it| it.enabled),
            ),
        ]
    }
}

#[test]
fn the_page_receives_what_we_want_and_nothing_else() {
    check(&Camera);
}
