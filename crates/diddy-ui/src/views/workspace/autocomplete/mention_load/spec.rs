use diddy_spec::{Model, Rule, check};

use super::*;

/// One composer. Its room changes `world` times, the user looks at another
/// room and comes back once, and switches the account there and back. A request
/// made while nobody is shown reads the stored names too.
struct Mentions;

const CHANGES: u8 = 2;
const SWITCHES: u8 = 2;

/// Whose member list it is, after which change it was read, and whether it is
/// the whole one and not only the stored names.
type List = (bool, u8, bool);

/// The stored names on their way. They arrive before or after the answer. Only
/// one read is followed at a time: failing and asking again would pile them up
/// without end.
#[derive(Clone, Debug)]
struct Read {
    request: Request,
    list: List,
    /// Of the latest request since the room was opened.
    current: bool,
}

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
    reads: Vec<Read>,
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
    Stored(usize),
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
            self.supersede();
            if self.load.members().is_empty() && self.reads.is_empty() {
                self.reads.push(Read {
                    request: request.clone(),
                    list: (self.account, self.world, false),
                    current: true,
                });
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

    /// No earlier request is the latest one any more.
    fn supersede(&mut self) {
        for pending in &mut self.pending {
            pending.current = false;
        }
        for read in &mut self.reads {
            read.current = false;
        }
    }

    fn answer(&mut self, i: usize, arrived: bool) {
        let pending = &self.pending[i];
        let members = arrived.then(|| vec![(pending.account, pending.world, true)]);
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
        actions.extend((0..s.reads.len()).map(Action::Stored));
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
        matches!(
            action,
            Action::Stored(_) | Action::Answer(_) | Action::Rest(_)
        )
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
            Action::Stored(i) => {
                let read = s.reads.remove(i);
                s.load
                    .stored(&read.request, Some(&place(s.account)), vec![read.list]);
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
                s.supersede();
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
                            .all(|(account, ..)| *account != after.account)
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
                            .all(|(account, ..)| *account == s.account)
                },
            ),
            Rule::always(
                "at most one load is under way",
                "□ |{r ∈ pending: ¬left(r)}| ≤ 1",
                |_, s: &State| s.pending.iter().filter(|pending| !pending.left).count() <= 1,
            ),
            Rule::settled(
                "an open menu ends up with the latest members",
                "◇□ (open ∧ ¬failed ⇒ shown = {(account, world, whole)})",
                |_, s: &State| {
                    !s.open || s.failed || s.load.members() == [(s.account, s.world, true)]
                },
            ),
            Rule::step(
                "stored names only fill an empty menu of their own request",
                "□ (a = stored(r) ⇒ shown′ = if current(r) ∧ account(r) = account ∧ shown = ∅ \
                 then names(r) else shown)",
                |_, s: &State, action: &Action, after: &State| {
                    let Action::Stored(i) = *action else {
                        return true;
                    };
                    let read = &s.reads[i];
                    if read.current && read.list.0 == s.account && s.load.members().is_empty() {
                        after.load.members() == [read.list]
                    } else {
                        after.load.members() == s.load.members()
                    }
                },
            ),
        ]
    }
}

#[test]
fn mention_replies() {
    check(&Mentions);
}
