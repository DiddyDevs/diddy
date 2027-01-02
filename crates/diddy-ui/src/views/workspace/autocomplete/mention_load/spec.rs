use diddy_spec::{Model, Rule, check};

use super::*;

/// One composer. Its room changes `world` times, the user looks at another
/// room and comes back once, and switches the account there and back.
struct Mentions;

const CHANGES: u8 = 2;
const SWITCHES: u8 = 2;

/// Whose member list it is, and after which change it was read.
type List = (bool, u8);

#[derive(Clone, Debug)]
struct Pending {
    request: Request,
    account: bool,
    /// The change it was made after. Whether the answer has a later one is
    /// up to the server, so it does not count.
    world: u8,
    /// The latest one since the room was opened.
    current: bool,
    /// Made before the room was opened anew or the account switched.
    left: bool,
    /// Answered; its pause is not over.
    resting: bool,
}

#[derive(Clone, Debug, Default)]
struct State {
    load: Load<List>,
    pending: Vec<Pending>,
    account: bool,
    /// An `@` word is being typed.
    open: bool,
    world: u8,
    /// The latest load failed and nothing asked again since.
    failed: bool,
    reopened: bool,
    switches: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Type,
    Close,
    Sync,
    Answer(usize),
    Fail(usize),
    Rest(usize),
    Reopen,
    Switch,
}

fn place(account: bool) -> Place {
    Place {
        account: if account { "other" } else { "me" }.into(),
        room: "a".into(),
    }
}

impl State {
    fn begin(&mut self) {
        if let Some(request) = self.load.begin(place(self.account)) {
            for earlier in &mut self.pending {
                earlier.current = false;
            }
            self.pending.push(Pending {
                request,
                account: self.account,
                world: self.world,
                current: true,
                left: false,
                resting: false,
            });
            self.failed = false;
        }
    }

    fn answer(&mut self, i: usize, arrived: bool) {
        let pending = &self.pending[i];
        let members = arrived.then(|| vec![(pending.account, pending.world)]);
        if !arrived && pending.current {
            self.failed = true;
        }
        if self
            .load
            .answer(&pending.request, Some(&place(self.account)), members)
        {
            self.pending[i].resting = true;
        } else {
            self.pending.remove(i);
        }
    }

    fn leave(&mut self) {
        self.open = false;
        for pending in &mut self.pending {
            pending.left = true;
        }
    }
}

impl Model for Mentions {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Type];
        if s.open {
            actions.push(Action::Close);
        }
        if s.world < CHANGES {
            actions.push(Action::Sync);
        }
        if !s.reopened {
            actions.push(Action::Reopen);
        }
        if s.switches < SWITCHES {
            actions.push(Action::Switch);
        }
        for (i, pending) in s.pending.iter().enumerate() {
            if pending.resting {
                actions.push(Action::Rest(i));
            } else {
                actions.extend([Action::Answer(i), Action::Fail(i)]);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(_) | Action::Rest(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Type => {
                s.open = true;
                s.begin();
            }
            Action::Close => s.open = false,
            Action::Sync => {
                s.world += 1;
                if s.load.invalidate(Some(&["a".into()])) && s.open {
                    s.begin();
                }
            }
            Action::Answer(i) => s.answer(i, true),
            Action::Fail(i) => s.answer(i, false),
            Action::Rest(i) => {
                let pending = s.pending.remove(i);
                if s.load.rested(&pending.request) && s.open {
                    s.begin();
                }
            }
            Action::Reopen => {
                s.load = Load::default();
                s.reopened = true;
                s.failed = false;
                for pending in &mut s.pending {
                    pending.current = false;
                }
                s.leave();
            }
            Action::Switch => {
                s.account = !s.account;
                s.switches += 1;
                s.leave();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only the current mention request may answer",
                "□ ∀ r ∈ pending: accepts(r) ⇔ current(r) ∧ account(r) = account",
                |_, s: &State| {
                    let here = place(s.account);
                    s.pending.iter().all(|pending| {
                        s.load.accepts(&pending.request, Some(&here))
                            == (pending.current && pending.account == s.account)
                    })
                },
            ),
            Rule::step(
                "neither a sync nor a failed load takes away members that are shown",
                "□ (a ≠ reopen ∧ shown ≠ ∅ ∧ account(shown) = account′ ⇒ shown′ ≠ ∅)",
                |_, s: &State, action: &Action, after: &State| {
                    matches!(action, Action::Reopen)
                        || s.load
                            .members()
                            .iter()
                            .all(|(account, _)| *account != after.account)
                        || !after.load.members().is_empty()
                },
            ),
            Rule::always(
                "members of another account are not offered",
                "□ (open ⇒ ∀ m ∈ shown: account(m) = account)",
                |_, s: &State| {
                    !s.open
                        || s.load
                            .members()
                            .iter()
                            .all(|(account, _)| *account == s.account)
                },
            ),
            Rule::always(
                "at most one load is under way",
                "□ |{r ∈ pending: ¬left(r)}| ≤ 1",
                |_, s: &State| s.pending.iter().filter(|pending| !pending.left).count() <= 1,
            ),
            Rule::settled(
                "an open menu ends up with the latest members",
                "◇□ (open ∧ ¬failed ⇒ shown = {(account, world)})",
                |_, s: &State| !s.open || s.failed || s.load.members() == [(s.account, s.world)],
            ),
        ]
    }
}

#[test]
fn mention_replies() {
    check(&Mentions);
}
