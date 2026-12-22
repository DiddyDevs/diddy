//! Which screen a room with a call shows, in every order in which hanging up, the end of the call
//! and the server's list of who is in it can come. A one-to-one call of ours with a friend.

use diddy_spec::{Model, Rule, check};

use super::tests::{person, session};
use super::*;

const ROOM: &str = "!dm:x";
const ME: &str = "@me:x";
const FRIEND: &str = "@friend:x";

struct Calling {
    /// How often somebody presses a button or a call breaks.
    clicks: u8,
}

#[derive(Clone, Debug, Default)]
struct State {
    ui: CallUiState,
    clicks: u8,
    /// Who is in the call, as the server has it.
    me: bool,
    friend: bool,
    /// The lists on their way to the UI.
    lists: Vec<Vec<String>>,
    /// What our call reports, on its way to the UI.
    reports: Vec<Option<CallStatus>>,
    /// Calls that ended because the friend left, and how often the user was told.
    over: u8,
    told: u8,
    /// The friend started a call after ours was over and all news of it had arrived.
    calls_again: bool,
    /// Our last call broke and the user has not closed the message.
    broke: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Join,
    HangUp,
    FriendJoins,
    FriendLeaves,
    ConnectionBreaks,
    CloseMessage,
    ListArrives,
    ReportArrives,
}

impl State {
    fn list(&mut self) {
        let people = [(self.me, ME), (self.friend, FRIEND)];
        let people = people.into_iter().filter(|(in_call, _)| *in_call);
        self.lists.push(people.map(|(_, id)| id.into()).collect());
    }

    fn friend_listed(&self) -> bool {
        self.ui.participants_in(ROOM).iter().any(|id| id == FRIEND)
    }

    fn in_call(&self) -> bool {
        self.ui.in_call(ROOM) || self.ui.joining(ROOM)
    }
}

fn report(status: Option<CallStatus>) -> CallEvent {
    CallEvent::Session(status.map(|status| {
        let mut view = session(ROOM, status);
        view.direct = true;
        if view.status == CallStatus::Connected {
            view.participants = vec![person(ME, true)];
        }
        view
    }))
}

impl Model for Calling {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.clicks < self.clicks {
            if !s.me && s.reports.is_empty() {
                actions.push(Action::Join);
            }
            // The buttons of a call that is up on screen.
            if s.me && s.ui.live_audio().is_some() {
                actions.extend([Action::HangUp, Action::ConnectionBreaks]);
            }
            actions.push(if s.friend {
                Action::FriendLeaves
            } else {
                Action::FriendJoins
            });
            if s.broke && s.reports.is_empty() {
                actions.push(Action::CloseMessage);
            }
        }
        if !s.lists.is_empty() {
            actions.push(Action::ListArrives);
        }
        if !s.reports.is_empty() {
            actions.push(Action::ReportArrives);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::ListArrives | Action::ReportArrives)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.clicks += u8::from(!self.must_happen(action));
        match action {
            Action::Join => {
                s.me = true;
                s.broke = false;
                s.calls_again = false;
                s.ui.start_join(ROOM);
                s.reports
                    .extend([Some(CallStatus::Connecting), Some(CallStatus::Connected)]);
                s.list();
            }
            Action::HangUp => {
                s.me = false;
                s.reports.push(None);
                s.list();
            }
            Action::FriendJoins => {
                s.friend = true;
                s.calls_again = !s.me && s.lists.is_empty() && s.reports.is_empty();
                s.list();
            }
            Action::FriendLeaves => {
                s.friend = false;
                s.calls_again = false;
                s.list();
                if s.me {
                    // The call ends by itself and reports it twice: with its last state and
                    // when it has cleaned up.
                    s.me = false;
                    s.over += 1;
                    let end = Some(CallStatus::Ended(CallEndReason::EverybodyLeft));
                    s.reports.extend([end.clone(), end]);
                    s.list();
                }
            }
            Action::ConnectionBreaks => {
                s.me = false;
                s.broke = true;
                s.reports
                    .push(Some(CallStatus::Ended(CallEndReason::ConnectionLost)));
                s.list();
            }
            Action::CloseMessage => {
                s.broke = false;
                s.ui.dismiss(ROOM);
            }
            Action::ListArrives => {
                let participants = s.lists.remove(0);
                s.ui.apply(CallEvent::RoomCall {
                    room_id: ROOM.into(),
                    participants,
                });
            }
            Action::ReportArrives => {
                let status = s.reports.remove(0);
                if status == Some(CallStatus::Connected) {
                    s.ui.join_finished(ROOM, None);
                }
                s.ui.apply(report(status));
                s.told += u8::from(s.ui.take_over().is_some());
            }
        }
    }

    /// `view` is the call view in the place of the messages, `friend` the friend in the list the UI
    /// has, `in` being in the call or getting in, `again` a call of the friend's after ours.
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "the end of a call brings back the messages",
                "□ (in ∧ ¬in′ ∧ ¬broke′ ⇒ ¬view′)",
                |_, before: &State, _, after: &State| {
                    !before.in_call()
                        || after.in_call()
                        || after.broke
                        || !after.ui.shows_call_view(ROOM)
                },
            ),
            Rule::settled(
                "in the end the call view is there only for a call or a failure",
                "◇□ ((in ∨ broke ⇒ view) ∧ (view ⇒ friend ∨ in ∨ broke))",
                |_, s: &State| {
                    let ours = s.in_call() || s.broke;
                    let view = s.ui.shows_call_view(ROOM);
                    (!ours || view) && (!view || ours || s.friend_listed())
                },
            ),
            Rule::settled(
                "a friend who calls again is shown",
                "◇□ (again ⇒ view)",
                |_, s: &State| !s.calls_again || s.ui.shows_call_view(ROOM),
            ),
            Rule::settled(
                "the user is told once that a call is over",
                "◇□ (told = over)",
                |_, s: &State| s.told == s.over,
            ),
            Rule::possible(
                "a call ends while the list still has us in it",
                "∃◇ (over ∧ ¬in ∧ me listed)",
                |_, s: &State| {
                    let listed = s.ui.participants_in(ROOM).iter().any(|id| id == ME);
                    s.told > 0 && !s.in_call() && listed
                },
            ),
        ]
    }
}

#[test]
fn which_screen_a_call_leaves_behind() {
    check(&Calling { clicks: 6 });
}
