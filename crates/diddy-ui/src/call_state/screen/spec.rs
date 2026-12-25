//! Whether the call screen shows, in every order in which taps, the answer to a join, the reports
//! of our call and the server's list of who is in it can come. A chat with a friend.

use diddy_core::{CallEndReason, CallEvent, CallStatus};
use diddy_spec::{Model, Rule, check};

use crate::call_state::CallUiState;
use crate::call_state::tests::{person, session};

const ROOM: &str = "!dm:x";
const ME: &str = "@me:x";
const FRIEND: &str = "@friend:x";

struct Calling {
    taps: u8,
}

#[derive(Clone, Debug, Default)]
struct State {
    ui: CallUiState,
    taps: u8,
    me: bool,
    friend: bool,
    lists: Vec<Vec<String>>,
    reports: Vec<Option<CallStatus>>,
    /// The join has not answered yet.
    answer: bool,
    /// The user wants to see the call.
    wanted: bool,
    broke: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// To the call screen, from the bar in the chat.
    Look,
    /// "Join" there, or in the chat.
    Join,
    /// Back to the chat.
    Minimise,
    HangUp,
    CloseMessage,
    FriendJoins,
    FriendLeaves,
    ConnectionBreaks,
    AnswerArrives,
    ListArrives,
    ReportArrives,
}

impl State {
    fn list(&mut self) {
        let people = [(self.me, ME), (self.friend, FRIEND)];
        let people = people.into_iter().filter(|(in_call, _)| *in_call);
        self.lists.push(people.map(|(_, id)| id.into()).collect());
    }

    fn shown(&self) -> bool {
        self.ui.screen().is_some()
    }

    fn all_arrived(&self) -> bool {
        self.lists.is_empty() && self.reports.is_empty() && !self.answer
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
        if s.taps < self.taps {
            if s.shown() {
                actions.push(Action::Minimise);
            } else if s.ui.shows_call_view(ROOM) && s.all_arrived() {
                actions.push(Action::Look);
            }
            if !s.me && s.all_arrived() {
                actions.push(Action::Join);
            }
            if s.me && s.ui.live_audio().is_some() {
                actions.extend([Action::HangUp, Action::ConnectionBreaks]);
            }
            if s.broke && s.all_arrived() {
                actions.push(Action::CloseMessage);
            }
            actions.push(if s.friend {
                Action::FriendLeaves
            } else {
                Action::FriendJoins
            });
        }
        if s.answer {
            actions.push(Action::AnswerArrives);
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
        use Action::{AnswerArrives, ListArrives, ReportArrives};
        matches!(action, AnswerArrives | ListArrives | ReportArrives)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.taps += u8::from(!self.must_happen(action));
        match action {
            Action::Look => {
                s.wanted = true;
                s.ui.open_screen(ROOM.into(), false);
            }
            Action::Join => {
                s.me = true;
                s.broke = false;
                s.wanted = true;
                s.answer = true;
                s.ui.start_join(ROOM);
                s.ui.open_screen(ROOM.into(), false);
                s.reports
                    .extend([Some(CallStatus::Connecting), Some(CallStatus::Connected)]);
                s.list();
            }
            Action::Minimise => {
                s.wanted = false;
                s.ui.close_screen();
            }
            Action::HangUp => {
                s.me = false;
                s.wanted = false;
                s.reports.push(None);
                s.list();
            }
            Action::CloseMessage => {
                s.broke = false;
                s.wanted = false;
                s.ui.dismiss(ROOM);
            }
            Action::FriendJoins => {
                s.friend = true;
                s.list();
            }
            Action::FriendLeaves => {
                s.friend = false;
                s.list();
                if s.me {
                    s.me = false;
                    s.reports
                        .push(Some(CallStatus::Ended(CallEndReason::EverybodyLeft)));
                    s.list();
                }
                // What broke still has its message.
                s.wanted &= s.broke;
            }
            Action::ConnectionBreaks => {
                s.me = false;
                s.broke = true;
                s.reports
                    .push(Some(CallStatus::Ended(CallEndReason::ConnectionLost)));
                s.list();
            }
            Action::AnswerArrives => {
                s.answer = false;
                s.ui.join_finished(ROOM, None);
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
                s.ui.apply(report(status));
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a call never opens its screen by itself",
                "□ (¬shown ∧ shown′ ⇒ a ∈ {look, join})",
                |_, before: &State, action, after: &State| {
                    before.shown()
                        || !after.shown()
                        || matches!(action, Action::Look | Action::Join)
                },
            ),
            Rule::settled(
                "the call screen shows as long as the user wants it and there is a call",
                "◇□ (shown = wanted)",
                |_, s: &State| s.shown() == s.wanted,
            ),
            Rule::possible(
                "the screen is closed while the friend goes on",
                "∃◇ (¬shown ∧ ¬me ∧ friend listed)",
                |_, s: &State| !s.shown() && !s.me && s.ui.shows_call_view(ROOM),
            ),
        ]
    }
}

#[test]
fn when_the_call_screen_shows() {
    check(&Calling { taps: 5 });
}
