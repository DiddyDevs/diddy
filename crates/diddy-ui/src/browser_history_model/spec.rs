//! Back and forward of a browser, in every order with taps, sheets that take a moment to go, a
//! dialog that stays, the answers of the browser, the timer and a reload.

use diddy_spec::{Model, Rule, check};

use super::*;

/// How often the user opens or closes something, and presses back.
const TAPS: u8 = 3;
const PRESSES: u8 = 3;
/// How much is open over the start at most.
const OPEN: usize = 2;

struct Pages;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Slides out, and counts as gone from then on.
    Screen,
    /// Counts until it is gone, and hears no second press.
    Sheet,
    /// A dialog that stays, such as one with something unsaved.
    Stubborn,
}

/// What the browser has still to answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Traversal {
    Press(isize),
    Go(isize),
    Leave(isize),
}

#[derive(Clone, Debug)]
struct State {
    history: History,
    /// The entry the browser is on, and how many it has.
    at: usize,
    entries: usize,
    /// The browser shows the page before Diddy.
    left: bool,
    /// The oldest first.
    queue: Vec<Traversal>,
    open: Vec<Kind>,
    /// The topmost is on its way out.
    closing: bool,
    /// What was closed by back, for a computer's forward.
    ahead: Vec<Kind>,
    timer: bool,
    taps: u8,
    presses: u8,
    went_forward: bool,
    reloaded: bool,
    /// By how much the last action asked Diddy to go back.
    asked: usize,
    mislabelled: bool,
    /// A press and a `Go` of ours were under way together: either may pass for the other.
    raced: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Tap(Kind),
    Close,
    Back,
    Forward,
    Reload,
    Arrive,
    Closed,
    Timer,
}

fn depth(s: &State) -> usize {
    s.open.len() - usize::from(s.closing && s.open.last() == Some(&Kind::Screen))
}

fn run(s: &mut State, steps: Vec<Step>) {
    for step in steps {
        match step {
            Step::Push(number) => {
                s.at += 1;
                s.entries = s.at + 1;
                s.mislabelled |= number != s.at;
            }
            Step::Go(delta) => {
                s.raced |= s.queue.iter().any(|t| matches!(t, Traversal::Press(_)));
                s.queue.push(Traversal::Go(delta));
            }
        }
    }
}

fn back_once(s: &mut State) {
    if s.closing {
        // A screen still sliding out is gone at once for the next one.
        if s.open.last() == Some(&Kind::Sheet) {
            return;
        }
        s.open.pop();
        s.closing = false;
    }
    if let Some(&top) = s.open.last()
        && top != Kind::Stubborn
    {
        s.closing = true;
        s.ahead.push(top);
    }
}

fn arrive(s: &mut State) {
    let (Traversal::Press(delta) | Traversal::Go(delta) | Traversal::Leave(delta)) =
        s.queue.remove(0);
    let Some(to) = s.at.checked_add_signed(delta) else {
        s.left = true;
        s.queue.clear();
        return;
    };
    if to >= s.entries {
        return;
    }
    s.at = to;
    let depth = depth(s);
    match s.history.popped(to, depth) {
        Some(Move::Back(times)) => {
            s.asked = times;
            for _ in 0..times {
                back_once(s);
            }
            s.timer = true;
        }
        Some(Move::Forward(times)) => {
            for _ in 0..times {
                if !s.closing
                    && s.open.len() < OPEN
                    && let Some(kind) = s.ahead.pop()
                {
                    s.open.push(kind);
                }
            }
        }
        Some(Move::Leave(delta)) => s.queue.push(Traversal::Leave(delta)),
        None => {}
    }
}

impl Model for Pages {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            history: History::new(0),
            at: 0,
            entries: 1,
            left: false,
            queue: Vec::new(),
            open: Vec::new(),
            closing: false,
            ahead: Vec::new(),
            timer: false,
            taps: 0,
            presses: 0,
            went_forward: false,
            reloaded: false,
            asked: 0,
            mislabelled: false,
            raced: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        if s.left {
            return Vec::new();
        }
        let mut actions = Vec::new();
        // Nobody taps and presses in the same instant, and a page that is leaving takes nothing.
        let busy = s
            .queue
            .iter()
            .any(|t| matches!(t, Traversal::Press(_) | Traversal::Leave(_)));
        if !busy {
            if s.taps < TAPS {
                if s.open.len() - usize::from(s.closing) < OPEN {
                    actions.extend([Kind::Screen, Kind::Sheet, Kind::Stubborn].map(Action::Tap));
                }
                if !s.open.is_empty() && !s.closing {
                    actions.push(Action::Close);
                }
            }
            if s.presses < PRESSES {
                actions.push(Action::Back);
            }
            if !s.went_forward && s.at + 1 < s.entries {
                actions.push(Action::Forward);
            }
        }
        if s.queue.is_empty() {
            if !s.reloaded {
                actions.push(Action::Reload);
            }
            // The browser answers long before the timer.
            if s.timer {
                actions.push(Action::Timer);
            }
        } else {
            actions.push(Action::Arrive);
        }
        if s.closing {
            actions.push(Action::Closed);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Arrive | Action::Closed | Action::Timer)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.asked = 0;
        if s.queue.is_empty() {
            s.raced = false;
        }
        match *action {
            Action::Tap(kind) => {
                s.taps += 1;
                if s.closing {
                    s.open.pop();
                    s.closing = false;
                }
                s.open.push(kind);
                s.ahead.clear();
            }
            Action::Close => {
                s.taps += 1;
                s.closing = true;
                s.ahead.clear();
            }
            Action::Back => {
                s.presses += 1;
                s.queue.push(Traversal::Press(-1));
            }
            Action::Forward => {
                s.went_forward = true;
                s.queue.push(Traversal::Press(1));
            }
            Action::Reload => {
                s.reloaded = true;
                s.history = History::new(s.at);
                s.open.clear();
                s.closing = false;
                s.ahead.clear();
                s.timer = false;
            }
            Action::Arrive => arrive(s),
            Action::Closed => {
                s.open.pop();
                s.closing = false;
            }
            Action::Timer => {
                s.timer = false;
                let depth = depth(s);
                let steps = s.history.settled(depth);
                run(s, steps);
            }
        }
        if !s.left {
            let depth = depth(s);
            let steps = s.history.depth(depth);
            run(s, steps);
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "every entry is numbered by where it lies",
                "□ ¬mislabelled",
                |_, s: &State| !s.mislabelled,
            ),
            Rule::settled(
                "once all is quiet the browser is as deep as Diddy",
                "◇□ (left ∨ entry = base + depth)",
                |_, s: &State| {
                    s.left
                        || (s.history.at == s.at
                            && s.history.going.is_none()
                            && s.at == s.history.base + depth(s))
                },
            ),
            Rule::always(
                "one press asks for one step",
                "□ asked ≤ 1",
                |_, s: &State| s.asked <= 1,
            ),
            Rule::step(
                "the answer to a Go of ours closes nothing",
                "□ (arrive(Go) ∧ ¬raced ⇒ asked′ = 0)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Arrive)
                        || !matches!(before.queue.first(), Some(Traversal::Go(_)))
                        || before.raced
                        || after.asked == 0
                },
            ),
            Rule::step(
                "what a press takes away is not put back",
                "□ (arrive(back) ∧ asked′ > 0 ⇒ entry′ < entry)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Arrive)
                        || before.queue.first() != Some(&Traversal::Press(-1))
                        || after.asked == 0
                        || after.at < before.at
                },
            ),
            Rule::step(
                "back leaves Diddy only from its start",
                "□ (¬left ∧ left′ ∧ ¬timer ⇒ depth = 0)",
                |_, before: &State, _, after: &State| {
                    before.left || !after.left || before.timer || depth(before) == 0
                },
            ),
            Rule::possible(
                "a press closes something that takes a moment to go",
                "∃◇ (asked > 0 ∧ closing)",
                |_, s: &State| s.asked > 0 && s.closing,
            ),
        ]
    }
}

#[test]
fn back_goes_back_in_every_order() {
    check(&Pages);
}
