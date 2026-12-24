//! The wait for a browser login, in every order in which the window loses and gets the focus,
//! the homeserver answers, the login ends and the user opens the page again or signs in anew.

use diddy_spec::{Model, Rule, check};

use super::*;

const ATTEMPTS: u8 = 2;

struct Waiting;

/// The login under way, as it really is.
#[derive(Clone, Debug)]
struct Login {
    number: u8,
    /// The browser was opened for it.
    opened: bool,
    /// The window was without focus since the page was last opened.
    left: bool,
}

#[derive(Clone, Debug)]
struct State {
    wait: BrowserWait,
    active: bool,
    login: Option<Login>,
    asked: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// The user picks the browser login, also while one waits.
    Begin,
    /// The window reports its focus, also without a change.
    Focus(bool),
    /// The homeserver answers and the browser opens.
    Open,
    /// Signed in, failed, timed out or cancelled.
    End,
    Reopen,
}

fn url(number: u8) -> String {
    format!("https://example.org/{number}")
}

impl Model for Waiting {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            wait: BrowserWait::default(),
            active: true,
            login: None,
            asked: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Focus(true), Action::Focus(false)];
        if s.asked < ATTEMPTS {
            actions.push(Action::Begin);
        }
        if let Some(login) = &s.login {
            actions.push(Action::End);
            actions.push(if login.opened {
                Action::Reopen
            } else {
                Action::Open
            });
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Open | Action::End)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Begin => {
                if s.wait.begin() {
                    s.asked += 1;
                    s.login = Some(Login {
                        number: s.asked,
                        opened: false,
                        left: false,
                    });
                }
            }
            Action::Focus(active) => {
                s.active = active;
                s.wait.window_activated(active);
                if let Some(login) = &mut s.login {
                    login.left |= login.opened && !active;
                }
            }
            Action::Open => {
                let login = s.login.as_mut().expect("under way");
                login.opened = true;
                login.left = !s.active;
                s.wait.opened(url(login.number));
            }
            Action::End => {
                s.login = None;
                s.wait.ended();
            }
            Action::Reopen => {
                s.login.as_mut().expect("under way").left = false;
                s.wait.reopen();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the question only comes to somebody who left the open page and is back",
                "□ (came_back ⇒ active ∧ opened ∧ left)",
                |_, s: &State| {
                    !s.wait.came_back()
                        || s.active && s.login.as_ref().is_some_and(|l| l.opened && l.left)
                },
            ),
            Rule::always(
                "whoever left the open page and is back gets the question",
                "□ (active ∧ opened ∧ left ⇒ came_back)",
                |_, s: &State| {
                    s.wait.came_back()
                        || !(s.active && s.login.as_ref().is_some_and(|l| l.opened && l.left))
                },
            ),
            Rule::always(
                "the page offered again is that of the login under way",
                "□ (url = page of the opened login)",
                |_, s: &State| {
                    let page = s.login.as_ref().filter(|l| l.opened).map(|l| url(l.number));
                    s.wait.url() == page.as_deref()
                },
            ),
            Rule::step(
                "a second login does not replace one that waits",
                "□ (Begin ∧ waiting ⇒ wait′ = wait)",
                |_, s: &State, action, next: &State| {
                    !matches!(action, Action::Begin) || s.login.is_none() || s.wait == next.wait
                },
            ),
            Rule::settled(
                "nothing waits once the login is over",
                "◇□ ¬waiting",
                |_, s: &State| !s.wait.is_waiting(),
            ),
            Rule::possible("the user is asked", "∃◇ came_back", |_, s: &State| {
                s.wait.came_back()
            }),
        ]
    }
}

#[test]
fn the_question_follows_the_user_back() {
    check(&Waiting);
}
