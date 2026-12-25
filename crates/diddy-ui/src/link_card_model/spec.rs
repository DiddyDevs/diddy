//! The list of links under a message, in every order of clicks, cards that
//! turn out empty and an edit that adds a link.

use diddy_spec::{Model, Rule, check};

use super::*;

const MESSAGE: &str = "$m";

struct Folding;

#[derive(Clone, Debug)]
struct State {
    links: Vec<&'static str>,
    /// Kept apart from `folds` only to print the state in a fixed order.
    open: Vec<&'static str>,
    unfolded: bool,
    playing: Option<&'static str>,
    lost: bool,
    added: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Row(&'static str),
    List,
    Play(&'static str),
    /// A card that was still loading turns out empty: its row leaves.
    Lose(&'static str),
    /// An edit puts another link in front.
    Add,
}

impl State {
    fn folds(&self) -> LinkFolds {
        let mut folds = LinkFolds::default();
        for url in &self.open {
            folds.toggle_row(MESSAGE, url);
        }
        if self.unfolded {
            folds.toggle_list(MESSAGE, &[]);
        }
        folds
    }

    fn shown(&self) -> Vec<&'static str> {
        let folds = self.folds();
        let count = self.links.len();
        self.links
            .iter()
            .enumerate()
            .filter(|(ix, url)| folds.shows(MESSAGE, url, *ix, count))
            .map(|(_, url)| *url)
            .collect()
    }

    fn keep(&mut self, folds: &LinkFolds, known: &[&'static str]) {
        self.open = known
            .iter()
            .copied()
            .filter(|url| folds.is_open(MESSAGE, url))
            .collect();
        self.unfolded = folds.is_unfolded(MESSAGE);
    }
}

const ALL: [&str; 6] = ["new", "a", "b", "c", "d", "e"];

impl Model for Folding {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            links: vec!["a", "b", "c", "d", "e"],
            open: Vec::new(),
            unfolded: false,
            playing: None,
            lost: false,
            added: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for url in s.shown() {
            actions.push(Action::Row(url));
            if s.open.contains(&url) && s.playing != Some(url) {
                actions.push(Action::Play(url));
            }
        }
        if LinkFolds::folds(s.links.len()) {
            actions.push(Action::List);
        }
        // Only a card that has not arrived can turn out empty, and such a row
        // cannot have been opened.
        if !s.lost && s.links.len() > 2 {
            actions.extend(
                s.links
                    .iter()
                    .filter(|url| !s.open.contains(url))
                    .map(|url| Action::Lose(url)),
            );
        }
        if !s.added && s.links.len() < 5 {
            actions.push(Action::Add);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Row(url) => {
                let mut folds = s.folds();
                if folds.toggle_row(MESSAGE, url) && s.playing == Some(url) {
                    s.playing = None;
                }
                s.keep(&folds, &ALL);
            }
            Action::List => {
                let mut folds = s.folds();
                let closed = folds.toggle_list(MESSAGE, &s.links);
                if s.playing.is_some_and(|url| closed.iter().any(|c| c == url)) {
                    s.playing = None;
                }
                s.keep(&folds, &ALL);
            }
            Action::Play(url) => s.playing = Some(url),
            Action::Lose(url) => {
                s.lost = true;
                s.links.retain(|link| *link != url);
            }
            Action::Add => {
                s.added = true;
                s.links.insert(0, "new");
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "what is open is shown",
                "□ (open(l) ⇒ shown(l))",
                |_, s: &State| s.open.iter().all(|url| s.shown().contains(url)),
            ),
            Rule::always(
                "a video plays only where it can be seen",
                "□ (playing = l ⇒ open(l))",
                |_, s: &State| s.playing.is_none_or(|url| s.open.contains(&url)),
            ),
            Rule::step(
                "folding leaves the first three",
                "□ (fold ⇒ shown′ = first 3)",
                |_, before: &State, action, after: &State| {
                    *action != Action::List
                        || !before.unfolded
                        || after.shown() == after.links[..FOLDED_ROWS]
                },
            ),
            Rule::step(
                "unfolding shows every link",
                "□ (unfold ⇒ shown′ = links)",
                |_, before: &State, action, after: &State| {
                    *action != Action::List || before.unfolded || after.shown() == after.links
                },
            ),
            Rule::possible(
                "a video plays in a row that folding would hide",
                "∃◇ (playing = links[4])",
                |_, s: &State| s.playing.is_some() && s.playing == s.links.get(4).copied(),
            ),
        ]
    }
}

#[test]
fn links_fold_and_open_in_any_order() {
    check(&Folding);
}
