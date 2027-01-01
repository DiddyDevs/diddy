//! The line above the unread messages while messages come, the user scrolls, looks away,
//! answers and jumps, in every order.

use diddy_core::{EventContent, EventItem, MessageStyle, UserRef};
use diddy_spec::{Model, Rule, check};

use super::*;

struct Reading;

/// Messages of the room when it is opened, and the newest one that can come one at a time.
const OPENED: usize = 3;
const MOST: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Newest,
    Message,
    Line,
}

#[derive(Clone, Debug)]
struct State {
    unread: UnreadLine,
    /// The messages of the room are `$1` to `$newest`, the oldest loaded one is `$from`.
    newest: usize,
    from: usize,
    /// Where the server has the room read up to, as far as it was told.
    server: usize,
    focused: bool,
    at_end: bool,
    /// The newest message that was on screen with somebody there.
    watched: usize,
    /// The first message that came unwatched since the end was last watched.
    missed: Option<usize>,
    view: Place,
    /// Where the user asked to go last.
    wanted: Place,
    /// Messages were asked for and have not come.
    loading: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open {
        read: usize,
        from: usize,
    },
    Message,
    /// What the sync brings at once after a sleep.
    Burst,
    /// The window gets or loses the focus.
    Focus,
    ScrollUp,
    ScrollToEnd,
    OlderPage,
    LineOnScreen,
    Jump,
    OpenLink,
    JumpToLatest,
    Arrive,
    /// Our read receipt gets to the server.
    Receipt,
    /// The core sends the messages once more.
    Again,
    MarkRead,
    Send,
    ReadElsewhere,
}

fn message(n: usize) -> TimelineItem {
    TimelineItem {
        id: n.to_string(),
        kind: ItemKind::Event(EventItem {
            event_id: Some(format!("${n}")),
            transaction_id: None,
            sender: UserRef {
                id: "@a:b".into(),
                name: "a".into(),
                avatar_url: None,
            },
            timestamp_ms: n as u64,
            is_own: false,
            send_state: SendState::Sent,
            read_receipts: Vec::new(),
            content: EventContent::Message {
                style: MessageStyle::Text,
                body: "hi".into(),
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
            relations: Default::default(),
        }),
    }
}

fn number(event: Option<&str>) -> Option<usize> {
    event?.strip_prefix('$')?.parse().ok()
}

impl State {
    fn watching(&self) -> bool {
        self.focused && self.at_end
    }

    fn items(&self) -> (Vec<TimelineItem>, TimelineIndex) {
        let items: Vec<_> = (self.from..=self.newest).map(message).collect();
        let mut index = TimelineIndex::default();
        index.rebuild(&items);
        (items, index)
    }

    fn latest(&self) -> String {
        format!("${}", self.newest)
    }

    /// What the view does after the messages changed.
    fn look(&mut self) {
        let (items, index) = self.items();
        let watching = self.watching();
        self.unread
            .look(&items, &index, &TimelineFilter::SHOW_ALL, watching);
    }

    /// What the view does when the end of the room comes to be watched, or is scrolled there.
    fn mark_read(&mut self) {
        if self.watching() {
            let latest = self.latest();
            self.unread.saw(Some(&latest));
            self.watched = self.newest;
            self.missed = None;
        }
    }

    fn come(&mut self, count: usize, watched: bool) {
        let first = self.newest + 1;
        self.newest += count;
        if watched {
            self.watched = self.newest;
            self.missed = None;
        } else {
            self.missed.get_or_insert(first);
        }
        self.look();
    }
}

impl Model for Reading {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            unread: UnreadLine::default(),
            newest: OPENED,
            from: OPENED,
            server: OPENED,
            focused: true,
            at_end: true,
            watched: 0,
            missed: None,
            view: Place::Newest,
            wanted: Place::Newest,
            loading: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        if !s.unread.opened {
            let mut actions = vec![Action::Focus];
            for read in [1, OPENED] {
                for from in [1, OPENED] {
                    actions.push(Action::Open { read, from });
                }
            }
            return actions;
        }
        let mut actions = vec![
            Action::Focus,
            Action::ScrollUp,
            Action::ScrollToEnd,
            Action::Jump,
            Action::OpenLink,
            Action::JumpToLatest,
            Action::Again,
            Action::MarkRead,
        ];
        if s.newest < MOST {
            actions.push(Action::Message);
            actions.push(Action::Send);
        }
        if s.newest <= MOST {
            actions.push(Action::Burst);
        }
        if s.from > 1 {
            actions.push(Action::OlderPage);
        }
        if s.unread.line.is_some() && !s.unread.passed {
            actions.push(Action::LineOnScreen);
        }
        if s.loading {
            actions.push(Action::Arrive);
        }
        if s.server < s.watched {
            actions.push(Action::Receipt);
        }
        if s.server < s.newest {
            actions.push(Action::ReadElsewhere);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Arrive)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let all = &TimelineFilter::SHOW_ALL;
        match *action {
            Action::Open { read, from } => {
                (s.from, s.server) = (from, read);
                let (items, index) = s.items();
                let read_up_to = format!("${read}");
                s.unread
                    .open(Some(&read_up_to), read < s.newest, &items, &index, all);
                let watching = s.watching();
                s.look();
                if watching {
                    s.watched = s.newest;
                }
            }
            Action::Message => {
                let watching = s.watching();
                s.come(1, watching);
            }
            Action::Burst => s.come(LATE, false),
            Action::Focus => {
                s.focused = !s.focused;
                if s.unread.opened {
                    s.mark_read();
                }
            }
            Action::ScrollUp => {
                s.unread.elsewhere();
                (s.at_end, s.view, s.wanted) = (false, Place::Message, Place::Message);
            }
            Action::ScrollToEnd => {
                s.unread.elsewhere();
                (s.at_end, s.view, s.wanted) = (true, Place::Newest, Place::Newest);
                s.mark_read();
            }
            Action::OlderPage => {
                s.from = 1;
                s.look();
            }
            Action::LineOnScreen => {
                s.unread.shown();
            }
            Action::Jump => {
                let (items, index) = s.items();
                match s.unread.jump(&items, &index, all) {
                    Some(Goal::Row(_)) => {
                        (s.at_end, s.view, s.wanted) = (false, Place::Line, Place::Line);
                    }
                    Some(Goal::Load(_)) => {
                        (s.at_end, s.wanted, s.loading) = (false, Place::Line, true);
                    }
                    None => {}
                }
            }
            Action::OpenLink => {
                s.unread.elsewhere();
                (s.at_end, s.view, s.wanted) = (false, Place::Message, Place::Message);
                s.loading = true;
            }
            Action::JumpToLatest => {
                s.unread.elsewhere();
                (s.at_end, s.view, s.wanted) = (true, Place::Newest, Place::Newest);
                s.mark_read();
            }
            Action::Arrive => {
                s.loading = false;
                s.from = 1;
                let jumped = s.unread.arrived();
                s.look();
                let (items, index) = s.items();
                if jumped && s.unread.row(&items, &index, all).is_some() {
                    s.view = Place::Line;
                }
            }
            Action::Receipt => s.server = s.watched,
            Action::Again => {
                let (items, index) = s.items();
                let read_up_to = format!("${}", s.server);
                s.unread
                    .open(Some(&read_up_to), s.server < s.newest, &items, &index, all);
                s.look();
            }
            // The view stays where it is. One's own message is nothing unread, so sending only has
            // to say that the room was read.
            Action::MarkRead | Action::Send => {
                let latest = s.latest();
                s.unread.read_all(Some(&latest));
                (s.server, s.watched, s.missed) = (s.newest, s.newest, None);
                s.wanted = s.view;
            }
            Action::ReadElsewhere => {
                s.server = s.newest;
                let (_, index) = s.items();
                let latest = s.latest();
                if s.unread.none_unread(&index, Some(&latest)) {
                    s.wanted = s.view;
                }
                (s.watched, s.missed) = (s.newest, None);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a line stays until everything is read or something new comes unwatched",
                "□ (line ≠ ∅ ∧ line′ ≠ line ⇒ read_all ∨ passed ∧ unwatched message)",
                |_, before: &State, action: &Action, after: &State| {
                    before.unread.line.is_none()
                        || after.unread.line == before.unread.line
                        || match action {
                            Action::MarkRead | Action::Send | Action::ReadElsewhere => true,
                            Action::Message => before.unread.passed && !before.watching(),
                            Action::Burst => before.unread.passed,
                            _ => false,
                        }
                },
            ),
            Rule::step(
                "a single message that comes while watching makes no line",
                "□ (watching ∧ message ∧ line = ∅ ∧ far = ∅ ⇒ line′ = ∅)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Message)
                        || !before.watching()
                        || before.unread.line.is_some()
                        || before.unread.far.is_some()
                        || after.unread.line.is_none()
                },
            ),
            Rule::step(
                "a new line is never above a message that was watched",
                "□ (line′ ≠ line ∧ line′ ≠ ∅ ∧ far = ∅ ⇒ line′ > watched)",
                |_, before: &State, _: &Action, after: &State| {
                    after.unread.line == before.unread.line
                        || before.unread.far.is_some()
                        || number(after.unread.line()).is_none_or(|line| line > before.watched)
                },
            ),
            Rule::always(
                "the line is not below a message that came unwatched",
                "□ (missed = m ⇒ far ≠ ∅ ∨ line ≤ m)",
                |_, s: &State| {
                    s.missed.is_none_or(|missed| {
                        s.unread.far.is_some()
                            || number(s.unread.line()).is_some_and(|line| line <= missed)
                    })
                },
            ),
            Rule::step(
                "reading everything takes the line away",
                "□ (mark read ∨ send ⇒ line′ = ∅ ∧ far′ = ∅)",
                |_, _: &State, action: &Action, after: &State| {
                    !matches!(action, Action::MarkRead | Action::Send)
                        || (after.unread.line.is_none() && after.unread.far.is_none())
                },
            ),
            Rule::step(
                "a later click wins over the jump to unread",
                "□ (view′ = line ∧ view ≠ line ⇒ wanted′ = line)",
                |_, before: &State, _: &Action, after: &State| {
                    after.view != Place::Line
                        || before.view == Place::Line
                        || after.wanted == Place::Line
                },
            ),
            Rule::settled(
                "the jump to unread gets to a line that loads",
                "◇□ (wanted = line ∧ line ≠ ∅ ⇒ view = line)",
                |_, s: &State| {
                    s.wanted != Place::Line || s.unread.line.is_none() || s.view == Place::Line
                },
            ),
        ]
    }
}

#[test]
fn reading_the_unread_messages() {
    check(&Reading);
}
