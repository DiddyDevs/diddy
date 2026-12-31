//! Programs hear of every new message once and in order, in every order in which messages are
//! sent, the server answers the sync with only the last of them, the answers arrive, and the sync
//! starts over. The history is asked page by page, as it is when the feed gets to it.

use diddy_spec::{Model, Rule, check};

use super::*;

const ROOM: &str = "!r";
/// There before the feed started.
const OLD: usize = 4;
/// Sent while it runs.
const SENT: usize = 5;
/// As small as it gets, so that a gap takes several.
const PAGE: usize = 2;
/// Enough for the longest gap there can be, not for the whole room.
const PAGES: usize = 3;
/// How often the sync starts over.
const RESTARTS: u8 = 1;

struct Feed;

#[derive(Clone, Debug)]
struct State {
    /// How many messages the room has. They are numbered from 0.
    messages: usize,
    /// How many of them the sync has answered with or skipped.
    synced: usize,
    /// Answers on their way: the last message, and whether there is more before it.
    answers: VecDeque<(usize, bool)>,
    restarts: u8,
    seen: Seen,
    told: Vec<usize>,
    /// The feed said that something is missing.
    missed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Send,
    /// The server answers the sync.
    Answer,
    /// The feed gets the next answer.
    Arrive,
    /// The server has forgotten the sync: it begins again with the last message of the room.
    StartOver,
}

/// Its ID and time: the feed started when the old ones were there.
fn message(number: usize) -> (String, u64, usize) {
    let sent = if number < OLD { 99 } else { 100 };
    (format!("${number}"), sent, number)
}

impl State {
    fn arrive(&mut self, last: usize, more: bool) {
        let mut batch = Batch::new(&self.seen, ROOM, vec![message(last)], more);
        // The token of an answer leads to what was before it.
        let mut before = last;
        for _ in 0..PAGES {
            if !batch.missed {
                break;
            }
            let from = before.saturating_sub(PAGE);
            let page = (from..before).rev().map(message).collect();
            batch.add_page(&self.seen, ROOM, page, from == 0);
            before = from;
        }
        let (new, missed) = batch.finish(&mut self.seen, ROOM);
        self.told.extend(new);
        self.missed |= missed;
    }
}

impl Model for Feed {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            messages: OLD,
            synced: 0,
            answers: VecDeque::new(),
            restarts: 0,
            seen: Seen {
                started_ms: 100,
                rooms: HashMap::new(),
            },
            told: Vec::new(),
            missed: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        [
            (s.messages < OLD + SENT).then_some(Action::Send),
            (s.synced < s.messages).then_some(Action::Answer),
            (!s.answers.is_empty()).then_some(Action::Arrive),
            (s.restarts < RESTARTS).then_some(Action::StartOver),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer | Action::Arrive)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Send => s.messages += 1,
            Action::Answer => {
                s.answers
                    .push_back((s.messages - 1, s.messages - s.synced > 1));
                s.synced = s.messages;
            }
            Action::Arrive => {
                let (last, more) = s.answers.pop_front().unwrap();
                s.arrive(last, more);
            }
            Action::StartOver => {
                s.restarts += 1;
                s.synced = 0;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "every new message is told",
                "◇□ (told = sent since the start)",
                |_, s: &State| (OLD..s.messages).all(|number| s.told.contains(&number)),
            ),
            Rule::always(
                "each once and in order",
                "□ (told is strictly increasing)",
                |_, s: &State| s.told.windows(2).all(|pair| pair[0] < pair[1]),
            ),
            Rule::always(
                "nothing from before the start",
                "□ (∀ m ∈ told: m is new)",
                |_, s: &State| s.told.iter().all(|number| *number >= OLD),
            ),
            Rule::always(
                "it says that something is missing only if so",
                "□ ¬missed",
                |_, s: &State| !s.missed,
            ),
            Rule::possible(
                "one answer stands for several messages",
                "∃◇ (more than a page is told at once)",
                |_, s: &State| {
                    s.answers
                        .front()
                        .is_some_and(|(last, more)| *more && last - s.told.len() > PAGE + OLD)
                },
            ),
        ]
    }
}

#[test]
fn programs_hear_of_every_message_in_every_order() {
    check(&Feed);
}
