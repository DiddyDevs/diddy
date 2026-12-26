//! Asking for presence, in every order in which a panel opens and closes, time passes, the server
//! answers, refuses or cannot be reached, and the account changes.

use diddy_spec::{Model, Rule, check};

use super::*;

const PEOPLE: [&str; 2] = ["@a:x", "@b:x"];
/// Two account changes: an answer can be for the account before the last.
const ACCOUNTS: u32 = 2;
/// Enough for a refusal to run out.
const HOURS: u8 = 2;

struct Asking;

#[derive(Clone, Debug)]
struct State {
    watch: PresenceWatch,
    now: Duration,
    hours: u8,
    panel_open: bool,
    /// Rounds the server has not answered, those of earlier accounts included.
    under_way: Vec<Round>,
}

#[derive(Clone, Copy, Debug)]
enum End {
    Told,
    Refused,
    /// The connection broke.
    Lost,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Panel(bool),
    Ask,
    Hour,
    Answer(usize, End),
    SwitchAccount,
}

impl State {
    fn own_rounds(&self) -> usize {
        let account = self.watch.account;
        self.under_way
            .iter()
            .filter(|round| round.account == account)
            .count()
    }
}

impl Model for Asking {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            watch: PresenceWatch::default(),
            now: Duration::ZERO,
            hours: 0,
            panel_open: false,
            under_way: Vec::new(),
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Panel(!s.panel_open), Action::Ask];
        if s.hours < HOURS {
            actions.push(Action::Hour);
        }
        if s.watch.account < ACCOUNTS {
            actions.push(Action::SwitchAccount);
        }
        for ix in 0..s.under_way.len() {
            actions.extend([End::Told, End::Refused, End::Lost].map(|end| Action::Answer(ix, end)));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(..))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Panel(open) => s.panel_open = open,
            Action::Ask => {
                let watched: &[&str] = if s.panel_open { &PEOPLE } else { &[] };
                s.under_way
                    .extend(s.watch.next(s.now, watched, &PEOPLE[..1]));
            }
            Action::Hour => {
                s.hours += 1;
                s.now += Duration::from_secs(60 * 60);
            }
            Action::Answer(ix, end) => {
                let round = s.under_way.remove(ix);
                let current = round.account == s.watch.account;
                let refused: &[String] = match end {
                    End::Refused => &round.people,
                    End::Told | End::Lost => &[],
                };
                if matches!(end, End::Told) && current {
                    for id in &round.people {
                        let presence = UserPresence {
                            user_id: id.clone(),
                            state: Presence::Online,
                            status_msg: None,
                            last_active_ago: None,
                        };
                        s.watch.answered(s.now, &presence);
                    }
                }
                s.watch.finished(&round, refused);
            }
            Action::SwitchAccount => s.watch.restart(),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::<Self>::always(
                "one round at a time",
                "□ |{r ∈ under way: r.account = account}| ≤ 1",
                |_, s| s.own_rounds() <= 1,
            ),
            Rule::<Self>::settled(
                "a round that ended makes room for the next",
                "◇□ ¬asking",
                |_, s| !s.watch.asking,
            ),
            Rule::<Self>::step(
                "an answer for another account changes nothing",
                "□ (answer(r) ∧ r.account ≠ account ⇒ watch′ = watch)",
                |_, before, action, after| match action {
                    Action::Answer(ix, _)
                        if before.under_way[*ix].account != before.watch.account =>
                    {
                        format!("{:?}", before.watch) == format!("{:?}", after.watch)
                    }
                    _ => true,
                },
            ),
            Rule::<Self>::step(
                "after an hour everybody looked at is asked for again",
                "□ (hour ∧ panel open ∧ ¬asking ⇒ next(now′) = people)",
                |_, before, action, after| match action {
                    Action::Hour if before.panel_open && !before.watch.asking => after
                        .watch
                        .clone()
                        .next(after.now, &PEOPLE, &[])
                        .is_some_and(|round| round.people.len() == PEOPLE.len()),
                    _ => true,
                },
            ),
            Rule::<Self>::possible(
                "an answer can be for the account before",
                "∃◇ (∃ r ∈ under way: r.account ≠ account)",
                |_, s| s.under_way.len() > s.own_rounds(),
            ),
        ]
    }
}

#[test]
fn asking_for_presence_in_every_order() {
    check(&Asking);
}
