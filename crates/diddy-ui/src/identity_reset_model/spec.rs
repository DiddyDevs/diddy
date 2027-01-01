//! An identity reset in every order of the server's answers, the approval on the account's page,
//! Cancel, "Try Again", a switch of the account and opening the question anew.

use diddy_spec::{Model, Rule, check};

use super::*;

const STARTS: u8 = 2;

struct Resets;

/// What is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Nothing,
    Question,
    Waiting,
    NewKey,
}

/// A request of the dialogs that has not been answered.
#[derive(Clone, Debug)]
struct Pending {
    run: u64,
    account: u8,
    /// Which one it waits for: the first answer, or the end of the wait.
    finish: bool,
    /// The question was opened anew since, which gives up on it.
    forgotten: bool,
}

#[derive(Clone, Debug)]
struct State {
    reset: IdentityReset,
    screen: Screen,
    account: u8,
    pending: Vec<Pending>,
    starts: u8,
    retries: u8,
    /// The identity of each account has been reset.
    new: [bool; 2],
    /// The last answer was a reset, and it was for the open question.
    unheard: bool,
    /// A new key was asked for without a reset of the account on screen.
    wrong_key: bool,
    /// An answer that was not due changed something.
    stray: bool,
}

#[derive(Clone, Copy, Debug)]
enum Answer {
    Done,
    Approve,
    Failed,
    Reset,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// Opens the question.
    Open,
    Begin,
    Cancel,
    /// Another dialog takes the place of this one.
    Leave,
    Retry,
    Switch,
    /// The server answers the `usize`th request.
    Answer(usize, Answer),
}

fn session(account: u8) -> String {
    format!("DEVICE{account}")
}

impl State {
    fn apply_next(&mut self, next: &Next<()>, run: u64) {
        match next {
            Next::Approve(_) => {
                self.screen = Screen::Waiting;
                self.pending.push(Pending {
                    run,
                    account: self.account,
                    finish: true,
                    forgotten: false,
                });
            }
            Next::NewKey => {
                self.wrong_key |= !self.new[usize::from(self.account)];
                self.screen = Screen::NewKey;
            }
            Next::Back => {
                if self.screen == Screen::Waiting {
                    self.screen = Screen::Question;
                }
            }
            Next::Failed(()) => {
                if matches!(self.screen, Screen::Question | Screen::Waiting) {
                    self.screen = Screen::Question;
                }
            }
            Next::CallOff | Next::Interrupted(_) | Next::Nothing => {}
        }
    }
}

impl Model for Resets {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            reset: IdentityReset::default(),
            screen: Screen::Nothing,
            account: 0,
            pending: Vec::new(),
            starts: 0,
            retries: 0,
            new: [false; 2],
            unheard: false,
            wrong_key: false,
            stray: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        match s.screen {
            Screen::Nothing | Screen::NewKey => actions.push(Action::Open),
            Screen::Question => {
                if s.starts < STARTS {
                    actions.push(Action::Begin);
                }
                if !s.reset.is_asking() {
                    actions.push(Action::Cancel);
                }
                actions.push(Action::Leave);
            }
            Screen::Waiting => {
                actions.extend([Action::Cancel, Action::Leave]);
                if s.retries < 1 {
                    actions.push(Action::Retry);
                }
            }
        }
        if s.account == 0 {
            actions.push(Action::Switch);
        }
        for (i, pending) in s.pending.iter().enumerate() {
            let answers: &[Answer] = if pending.finish {
                &[
                    Answer::Reset,
                    Answer::Cancelled,
                    Answer::Interrupted,
                    Answer::Failed,
                ]
            } else {
                &[Answer::Done, Answer::Approve, Answer::Failed]
            };
            actions.extend(answers.iter().map(|answer| Action::Answer(i, *answer)));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(..))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.unheard = false;
        match *action {
            Action::Open => {
                s.reset.open(session(s.account));
                s.screen = Screen::Question;
                for pending in &mut s.pending {
                    pending.forgotten = true;
                }
            }
            Action::Begin => {
                if let Some(run) = s.reset.begin() {
                    s.starts += 1;
                    s.pending.push(Pending {
                        run,
                        account: s.account,
                        finish: false,
                        forgotten: false,
                    });
                }
            }
            Action::Cancel => {
                if s.reset.cancel() {
                    s.screen = match s.screen {
                        Screen::Waiting => Screen::Question,
                        _ => Screen::Nothing,
                    };
                }
            }
            Action::Leave => {
                s.reset.cancel();
                s.screen = Screen::Nothing;
            }
            Action::Retry => {
                if let Some(run) = s.reset.retry() {
                    s.retries += 1;
                    s.pending.push(Pending {
                        run,
                        account: s.account,
                        finish: true,
                        forgotten: false,
                    });
                }
            }
            Action::Switch => {
                s.account = 1;
                s.reset.cancel();
                s.screen = Screen::Nothing;
            }
            Action::Answer(i, answer) => {
                let pending = s.pending.remove(i);
                if matches!(answer, Answer::Done | Answer::Reset) {
                    s.new[usize::from(pending.account)] = true;
                }
                let due = pending.run == s.reset.run && pending.account == s.account;
                let before = s.reset.clone();
                let on_screen = session(s.account);
                let on_screen = Some(on_screen.as_str());
                let next = if pending.finish {
                    let result = match answer {
                        Answer::Reset => Ok(ResetEnd::Reset),
                        Answer::Cancelled => Ok(ResetEnd::Cancelled),
                        Answer::Interrupted => Ok(ResetEnd::Interrupted(String::new())),
                        _ => Err(()),
                    };
                    s.reset.finished(pending.run, on_screen, result)
                } else {
                    let result = match answer {
                        Answer::Done => Ok(ResetStep::Done),
                        Answer::Approve => Ok(ResetStep::Approve { url: String::new() }),
                        _ => Err(()),
                    };
                    s.reset.begun(pending.run, on_screen, result)
                };
                s.stray |= !due
                    && (next != Next::Nothing || format!("{before:?}") != format!("{:?}", s.reset));
                s.unheard =
                    due && !pending.forgotten && matches!(answer, Answer::Done | Answer::Reset);
                s.apply_next(&next, pending.run);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a finished reset ends at the new key",
                "□ (answer = reset ∧ due ⇒ screen = NewKey)",
                |_, s: &State| !s.unheard || s.screen == Screen::NewKey,
            ),
            Rule::always(
                "a new key is only asked for after a reset of this account",
                "□ (screen = NewKey ⇒ new(account))",
                |_, s: &State| !s.wrong_key,
            ),
            Rule::always(
                "an answer for another session or an older start changes nothing",
                "□ (¬due ∧ answer ⇒ reset′ = reset ∧ next = Nothing)",
                |_, s: &State| !s.stray,
            ),
            Rule::settled(
                "nothing is left waiting once every answer is in",
                "◇□ phase ∈ {Idle, Interrupted}",
                |_, s: &State| {
                    // A switch of the account ends the wait without an answer.
                    s.account != 0 || matches!(s.reset.phase, Phase::Idle | Phase::Interrupted)
                },
            ),
            Rule::possible(
                "a new key can be asked for",
                "∃◇ (screen = NewKey ∧ account = 0)",
                |_, s: &State| s.screen == Screen::NewKey && s.account == 0,
            ),
        ]
    }
}

#[test]
fn identity_reset() {
    check(&Resets);
}
