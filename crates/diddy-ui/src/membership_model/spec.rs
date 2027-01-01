//! A request to join, answered from the member list while it is withdrawn,
//! made anew and listed again in any order.

use diddy_core::moderation::ModerationAction;
use diddy_core::{MemberSummary, Membership};
use diddy_spec::{Model, Rule, check};

use super::KnockAnswers;

const USER: &str = "@bob:example.org";

struct Requests;

#[derive(Clone, Debug, Default)]
struct State {
    answers: KnockAnswers,
    /// How many requests were made; each is known by its number.
    made: u64,
    /// The request the homeserver has.
    asking: Option<u64>,
    /// The request the list shows.
    shown: Option<u64>,
    /// Requests whose answer is under way.
    pending: Vec<u64>,
    /// Requests the homeserver has taken an answer for.
    served: Vec<u64>,
}

#[derive(Clone, Debug)]
enum Action {
    Knock,
    Withdraw,
    Click,
    /// The homeserver takes the answer.
    Serve(u64),
    /// The answer comes back, as failed if the homeserver did not take it.
    Reply(u64),
    /// The list catches up with the homeserver.
    Sync,
    /// The same list is read once more.
    Again,
}

fn asking(since: u64) -> MemberSummary {
    MemberSummary {
        user_id: USER.to_owned(),
        display_name: None,
        avatar_url: None,
        power_level: 0,
        membership: Membership::Knocked,
        since: Some(since),
        bot: false,
        reason: None,
    }
}

fn list(state: &mut State) {
    let members: Vec<MemberSummary> = state.shown.map(asking).into_iter().collect();
    state.answers.listed(&members);
}

impl Model for Requests {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = vec![Action::Again];
        if state.asking.is_some() {
            actions.push(Action::Withdraw);
        } else if state.made < 2 {
            actions.push(Action::Knock);
        }
        if state.shown.is_some() && state.pending.len() < 2 {
            actions.push(Action::Click);
        }
        for &since in &state.pending {
            actions.push(Action::Reply(since));
            if state.asking == Some(since) {
                actions.push(Action::Serve(since));
            }
        }
        if state.shown != state.asking {
            actions.push(Action::Sync);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Reply(_) | Action::Sync)
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Knock => {
                state.made += 1;
                state.asking = Some(state.made);
            }
            Action::Withdraw => state.asking = None,
            Action::Click => {
                if let Some(since) = state.shown
                    && state
                        .answers
                        .start(USER, Some(since), ModerationAction::Kick)
                {
                    state.pending.push(since);
                }
            }
            Action::Serve(since) => {
                state.asking = None;
                state.served.push(since);
            }
            Action::Reply(since) => {
                state.pending.retain(|pending| *pending != since);
                if !state.served.contains(&since) {
                    state.answers.failed(USER, Some(since));
                }
            }
            Action::Sync => {
                state.shown = state.asking;
                list(state);
            }
            Action::Again => list(state),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::<Self>::step(
                "a request is answered once",
                "□ (sends(r) ⇒ r ∉ pending ∧ r ∉ served)",
                |_, before: &State, _: &Action, after: &State| {
                    after.pending.len() <= before.pending.len()
                        || after.pending.last().is_some_and(|sent| {
                            !before.pending.contains(sent) && !before.served.contains(sent)
                        })
                },
            ),
            Rule::<Self>::always(
                "the buttons wait while their answer is under way",
                "□ (shown = r ∧ r ∈ pending ⇒ running)",
                |_, state: &State| {
                    state.shown.is_none_or(|shown| {
                        !state.pending.contains(&shown) || state.answers.running(USER).is_some()
                    })
                },
            ),
            Rule::<Self>::settled(
                "no button is left waiting",
                "◇□ ¬running",
                |_, state: &State| state.answers.running(USER).is_none(),
            ),
        ]
    }
}

#[test]
fn requests_to_join_are_answered_once() {
    check(&Requests);
}
