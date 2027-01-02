use diddy_core::PreviewText;
use diddy_spec::{Model, Rule, check};

use super::*;

struct Saved;

const MESSAGES: [usize; 2] = [0, 1];

fn key(message: usize) -> Key {
    ("!room".into(), format!("${message}"))
}

/// What the server says to `account` about a message.
fn answer(account: u8, deleted: bool) -> MessagePreview {
    if deleted {
        return MessagePreview::Gone;
    }
    MessagePreview::Found {
        sender_id: account.to_string(),
        sender_name: String::new(),
        timestamp_ms: 0,
        body: PreviewText::Message,
        trust: None,
    }
}

#[derive(Clone, Copy, Debug)]
struct Request {
    ticket: u64,
    message: usize,
    account: u8,
    deleted: bool,
}

#[derive(Clone, Debug, Default)]
struct State {
    previews: Previews<1>,
    account: u8,
    open: bool,
    unsaved: bool,
    deleted: BTreeSet<usize>,
    /// Deleted, or asked for in vain, since the page was last opened.
    behind: BTreeSet<usize>,
    asking: Vec<Request>,
    visits: u8,
    failures: u8,
}

impl State {
    fn listed(&self) -> impl Iterator<Item = usize> + '_ {
        MESSAGES
            .into_iter()
            .filter(|&message| !(self.unsaved && message == 0))
    }

    fn list(&mut self) {
        let keys: Vec<Key> = self.listed().map(key).collect();
        self.previews.list(keys);
        self.fetch();
    }

    fn fetch(&mut self) {
        while let Some((ticket, asked)) = self.previews.start() {
            let message = MESSAGES
                .into_iter()
                .find(|&message| key(message) == asked)
                .expect("a listed message");
            self.asking.push(Request {
                ticket,
                message,
                account: self.account,
                deleted: self.deleted.contains(&message),
            });
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open,
    Delete(usize),
    Unsave,
    Switch,
    Answer(usize),
    Fail(usize),
}

impl Model for Saved {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.visits < 3 {
            actions.push(Action::Open);
        }
        actions.extend(
            MESSAGES
                .into_iter()
                .filter(|message| !s.deleted.contains(message))
                .map(Action::Delete),
        );
        if !s.unsaved {
            actions.push(Action::Unsave);
        }
        if s.account == 0 {
            actions.push(Action::Switch);
        }
        actions.extend((0..s.asking.len()).map(Action::Answer));
        if s.failures == 0 {
            actions.extend((0..s.asking.len()).map(Action::Fail));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Open => {
                s.visits += 1;
                s.open = true;
                s.behind.clear();
                s.previews.visit();
                s.list();
            }
            Action::Delete(message) => {
                s.deleted.insert(message);
                s.behind.insert(message);
            }
            Action::Unsave => {
                s.unsaved = true;
                if s.open {
                    s.list();
                }
            }
            Action::Switch => {
                s.account += 1;
                s.open = false;
                s.previews.clear();
            }
            Action::Answer(index) => {
                let request = s.asking.remove(index);
                s.previews.answer(
                    request.ticket,
                    &key(request.message),
                    Some(answer(request.account, request.deleted)),
                );
                s.fetch();
            }
            Action::Fail(index) => {
                let request = s.asking.remove(index);
                s.failures += 1;
                s.behind.insert(request.message);
                s.previews
                    .answer(request.ticket, &key(request.message), None);
                s.fetch();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only messages of the signed-in account are shown",
                "□ ∀ m: shown(m) = Found(a) ⇒ a = account",
                |_, s: &State| {
                    MESSAGES.into_iter().all(|message| {
                        !matches!(
                            s.previews.get(&key(message)),
                            Some(MessagePreview::Found { sender_id, .. })
                                if *sender_id != s.account.to_string()
                        )
                    })
                },
            ),
            Rule::always(
                "no more than the limit is asked for at a time",
                "□ |running| ≤ limit",
                |_, s: &State| s.previews.running.len() <= 1,
            ),
            Rule::step(
                "opening the page keeps the cached rows",
                "□ (Open ⇒ ∀ m ∈ listed ∩ cache: shown′(m) = shown(m))",
                |_, s: &State, action, next: &State| {
                    !matches!(action, Action::Open)
                        || s.listed().map(key).all(|key| {
                            !s.previews.cache.contains_key(&key)
                                || next.previews.get(&key) == s.previews.get(&key)
                        })
                },
            ),
            Rule::settled(
                "an opened page shows what the server says",
                "◇□ (open ⇒ ∀ m ∈ listed ∖ behind: shown(m) = server(m))",
                |_, s: &State| {
                    !s.open
                        || s.listed()
                            .filter(|message| !s.behind.contains(message))
                            .all(|message| {
                                let server = answer(s.account, s.deleted.contains(&message));
                                s.previews.get(&key(message)) == Some(&server)
                            })
                },
            ),
        ]
    }
}

#[test]
fn saved_previews_in_any_order() {
    check(&Saved);
}
