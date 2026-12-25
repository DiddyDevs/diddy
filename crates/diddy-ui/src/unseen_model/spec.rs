//! The number on "Jump to Latest", in every order in which messages arrive,
//! are deleted or load, and one scrolls.

use diddy_core::{EventItem, MessageRelations, MessageStyle, SendState, UserRef};
use diddy_spec::{Model, Rule, check};

use super::*;

struct Reading;

#[derive(Clone, Debug)]
struct State {
    items: Vec<TimelineItem>,
    at_bottom: bool,
    unseen: Unseen,
    /// Messages of others that came in since the end was on screen.
    missed: usize,
    arrivals: u8,
    scrolls: u8,
    older: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Arrive { own: bool },
    LoadOlder,
    ScrollUp,
    ScrollDown,
}

fn message(id: &str, own: bool) -> TimelineItem {
    TimelineItem {
        id: id.into(),
        kind: ItemKind::Event(EventItem {
            event_id: Some(id.into()),
            transaction_id: None,
            sender: UserRef {
                id: "@a:x".into(),
                name: "a".into(),
                avatar_url: None,
            },
            timestamp_ms: 0,
            is_own: own,
            send_state: SendState::Sent,
            read_receipts: Vec::new(),
            content: EventContent::Message {
                style: MessageStyle::Text,
                body: id.into(),
                formatted_html: None,
                edited: false,
            },
            category: Default::default(),
            is_state: false,
            mentions_me: false,
            card: None,
            card_action: false,
            trust: None,
            turns_on_encryption: false,
            encrypted: false,
            relations: MessageRelations::default(),
        }),
    }
}

impl State {
    fn look(&mut self) {
        self.unseen
            .look(&self.items, self.at_bottom, &TimelineFilter::SHOW_ALL);
        if self.at_bottom {
            self.missed = 0;
        }
    }
}

impl Model for Reading {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            items: vec![message("first", false)],
            at_bottom: true,
            unseen: Unseen::default(),
            missed: 0,
            arrivals: 0,
            scrolls: 0,
            older: false,
        };
        state.look();
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.arrivals < 4 {
            actions.extend([true, false].map(|own| Action::Arrive { own }));
        }
        if s.scrolls < 4 {
            actions.push(if s.at_bottom {
                Action::ScrollUp
            } else {
                Action::ScrollDown
            });
        }
        if !s.older {
            actions.push(Action::LoadOlder);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Arrive { own } => {
                s.arrivals += 1;
                s.items.push(message(&s.arrivals.to_string(), own));
                s.missed += usize::from(!own);
            }
            Action::LoadOlder => {
                s.older = true;
                s.items.insert(0, message("older", false));
            }
            Action::ScrollUp | Action::ScrollDown => {
                s.scrolls += 1;
                s.at_bottom = !s.at_bottom;
            }
        }
        s.look();
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the pill counts what came in since the end was on screen",
                "□ (count = missed)",
                |_, s: &State| s.unseen.count() == s.missed,
            ),
            Rule::possible(
                "messages are missed",
                "∃◇ (count = 4)",
                |_, s: &State| s.unseen.count() == 4,
            ),
        ]
    }
}

#[test]
fn the_pill_counts_missed_messages() {
    check(&Reading);
}
