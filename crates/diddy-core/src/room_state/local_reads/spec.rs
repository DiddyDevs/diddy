//! The badge of a room that is read while messages, receipts and counts are on their way, in
//! every order: it loses what was read at once, and never a message that was not.

use diddy_spec::{Model, Rule, check};

use super::super::select_counts;
use super::*;

/// How many messages the room gets, and how often it is read.
const MESSAGES: u8 = 3;
const READS: usize = 2;

/// What the server says of the counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Server {
    /// Nothing, as Synapse's sliding sync. The same as an encrypted room, where nobody asks it.
    Silent,
    /// Each change.
    Exact,
    /// Only along with a message, as tuwunel's: nothing after a receipt.
    WithMessages,
}

struct OneRoom(Server);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The user has read, the counts are being looked up.
    Asked,
    /// The room counts as read, the receipt is under way.
    Marked,
    Arrived,
    Failed,
}

#[derive(Clone, Debug)]
struct Seen {
    ticket: u64,
    /// The number of the last message that was read.
    target: u8,
    stage: Stage,
}

/// How many messages there are, and the last one with a receipt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Room {
    messages: u8,
    receipt: u8,
}

#[derive(Clone, Debug, Default)]
struct State {
    server: Room,
    /// The last sync response. Its counts from the server are there at once.
    synced: Room,
    reported: u8,
    /// What the client counted itself, which it does a moment after the response.
    client: Room,
    reads: Vec<Seen>,
    local: LocalReads,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Message,
    Sync,
    ClientCounts,
    /// The user reads all that is there.
    Read,
    Mark(usize),
    Arrive(usize),
    Fail(usize),
    /// The room list goes out, for whatever reason.
    Rebuild,
}

fn room() -> OwnedRoomId {
    RoomId::parse("!read:x.org").expect("room id")
}

/// The event id of a message. Number 0 is none.
fn event(message: u8) -> Option<OwnedEventId> {
    (message > 0).then(|| EventId::parse(format!("${message}")).expect("event id"))
}

fn client_counts(notifications: u8) -> ClientCounts {
    ClientCounts {
        notifications: notifications.into(),
        mentions: 0,
    }
}

fn counts(s: &State) -> RoomCounts {
    RoomCounts {
        server: ServerCounts {
            notifications: s.reported.into(),
            highlights: 0,
        },
        client: client_counts(s.client.messages - s.client.receipt),
        counted_from: event(s.client.receipt),
    }
}

/// What the badge says if the list goes out now.
fn shown(s: &State) -> u64 {
    let (server, client) = s.local.clone().above(&room(), &counts(s));
    select_counts(false, server, client).notifications
}

fn last_read(s: &State) -> u8 {
    s.reads.last().map_or(0, |read| read.target)
}

impl OneRoom {
    /// A server that counts says something in between when the receipts of two reads come back
    /// one by one, and its counts do not say which one they are after.
    fn is_precise(&self, s: &State) -> bool {
        self.0 == Server::Silent || s.reads.len() < 2
    }
}

impl Model for OneRoom {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Rebuild];
        if s.server.messages < MESSAGES {
            actions.push(Action::Message);
        }
        if s.client != s.synced {
            actions.push(Action::ClientCounts);
        } else if s.synced != s.server {
            actions.push(Action::Sync);
        }
        if s.reads.len() < READS && s.client.messages > last_read(s) {
            actions.push(Action::Read);
        }
        for (at, read) in s.reads.iter().enumerate() {
            match read.stage {
                Stage::Asked => actions.push(Action::Mark(at)),
                Stage::Marked => actions.extend([Action::Arrive(at), Action::Fail(at)]),
                Stage::Arrived | Stage::Failed => {}
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Message | Action::Read | Action::Rebuild)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Message => s.server.messages += 1,
            Action::Sync => {
                let says = match self.0 {
                    Server::Silent => false,
                    Server::Exact => true,
                    Server::WithMessages => s.server.messages != s.synced.messages,
                };
                if says {
                    s.reported = s.server.messages - s.server.receipt;
                }
                s.synced = s.server;
            }
            Action::ClientCounts => s.client = s.synced,
            Action::Read => {
                let ticket = s.local.ticket();
                s.reads.push(Seen {
                    ticket,
                    target: s.client.messages,
                    stage: Stage::Asked,
                });
            }
            Action::Mark(at) => {
                let counts = counts(s);
                let read = &mut s.reads[at];
                read.stage = Stage::Marked;
                // The client counts only from its receipt on, which may be after the target.
                let unseen = client_counts(s.client.messages - read.target);
                let target = event(read.target);
                s.local.mark(&room(), read.ticket, target, &counts, unseen);
            }
            Action::Arrive(at) => {
                s.reads[at].stage = Stage::Arrived;
                s.server.receipt = s.server.receipt.max(s.reads[at].target);
            }
            Action::Fail(at) => {
                s.reads[at].stage = Stage::Failed;
                s.local.failed(&room(), s.reads[at].ticket);
            }
            Action::Rebuild => {
                let counts = counts(s);
                s.local.above(&room(), &counts);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a message that was not read counts",
                "□ (shown ≥ messages(client) − last read)",
                |_, s: &State| shown(s) >= u64::from(s.client.messages - last_read(s)),
            ),
            Rule::always(
                "once a read is marked only what came after it counts",
                "□ (last read ∈ {marked, arrived} ∧ precise ⇒ shown ≤ messages(server) − last read)",
                |model: &Self, s: &State| {
                    let marked = (s.reads.last())
                        .is_some_and(|read| matches!(read.stage, Stage::Marked | Stage::Arrived));
                    !marked
                        || !model.is_precise(s)
                        || shown(s) <= u64::from(s.server.messages - last_read(s))
                },
            ),
            Rule::settled(
                "in the end the badge says what the server knows",
                "◇□ (precise ∨ server exact ⇒ shown = messages(server) − receipt(server))",
                |model: &Self, s: &State| {
                    !(model.is_precise(s) || model.0 == Server::Exact)
                        || shown(s) == u64::from(s.server.messages - s.server.receipt)
                },
            ),
            Rule::possible(
                "the badge is gone before the server knows",
                "∃◇ (shown = 0 ∧ messages(client) > 0 ∧ receipt(server) = 0)",
                |_, s: &State| shown(s) == 0 && s.client.messages > 0 && s.server.receipt == 0,
            ),
        ]
    }
}

#[test]
fn the_clients_own_counts() {
    check(&OneRoom(Server::Silent));
}

#[test]
fn a_server_that_counts() {
    check(&OneRoom(Server::Exact));
}

#[test]
fn a_server_that_says_nothing_after_a_receipt() {
    check(&OneRoom(Server::WithMessages));
}
