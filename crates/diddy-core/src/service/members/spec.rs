//! The open member list shows what the server has in the end, and reads everybody only when it has
//! to, in every order in which sync, the timers and the reads themselves can come.

use diddy_spec::{Model, Rule, check};

use super::*;

/// How often something changes in the room.
const CHANGES: u8 = 3;
const USERS: [&str; 2] = ["@ann:x.org", "@bob:x.org"];
/// Where the version of the power levels is kept, after those of the [`USERS`].
const LEVELS: usize = USERS.len();

/// The version of each member and of the power levels.
type Versions = [u8; USERS.len() + 1];

struct Panel;

/// How far reading everybody is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    /// The server is asked if something is missing.
    Asked,
    /// Everything is stored, and now read from there.
    Stored,
}

#[derive(Clone, Debug)]
struct State {
    pending: Pending,
    now: Duration,
    server: Versions,
    store: Versions,
    shown: Versions,
    /// Sync left something out that is not in the store.
    missing: bool,
    /// Sent and not heard yet.
    members: Vec<RoomMembersUpdate>,
    gaps: u8,
    reading: Option<Reading>,
    changes: u8,
    waited: bool,
    /// How often everybody was read, after the first time.
    full_reads: u8,
    /// Gaps and changed power levels so far.
    reasons: u8,
    /// Since everybody was read last, changed power levels were heard of.
    levels_heard: bool,
    last_read: Duration,
    /// A change showed without reading everybody.
    patched: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// Sync brings a new member event.
    Member(usize),
    PowerLevels,
    /// Sync says that it left something out, which was about Ann.
    Gap,
    HearMembers,
    HearGap,
    /// The wait is over, and what has to be read is.
    Due,
    Answer,
    Read,
    /// Nothing happens for a long time.
    Wait,
}

fn update(user: Option<usize>) -> RoomMembersUpdate {
    RoomMembersUpdate::Partial {
        user_ids: user
            .map(|user| UserId::parse(USERS[user]).unwrap())
            .into_iter()
            .collect(),
        power_levels_changed: user.is_none(),
    }
}

impl Model for Panel {
    type State = State;
    type Action = Action;

    /// The panel was just opened.
    fn start(&self) -> State {
        State {
            pending: Pending::default(),
            now: Duration::ZERO,
            server: [0; _],
            store: [0; _],
            shown: [0; _],
            missing: true,
            members: Vec::new(),
            gaps: 0,
            reading: Some(Reading::Asked),
            changes: 0,
            waited: false,
            full_reads: 0,
            reasons: 0,
            levels_heard: false,
            last_read: Duration::ZERO,
            patched: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.changes < CHANGES {
            actions.extend([
                Action::Member(0),
                Action::Member(1),
                Action::PowerLevels,
                Action::Gap,
            ]);
        }
        match s.reading {
            Some(Reading::Asked) => actions.push(Action::Answer),
            Some(Reading::Stored) => actions.push(Action::Read),
            None => {
                if !s.members.is_empty() {
                    actions.push(Action::HearMembers);
                }
                if s.gaps > 0 {
                    actions.push(Action::HearGap);
                }
                if s.pending.due().is_some() {
                    actions.push(Action::Due);
                } else if !s.waited {
                    actions.push(Action::Wait);
                }
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::HearMembers | Action::HearGap | Action::Due | Action::Answer | Action::Read
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Member(user) => {
                s.changes += 1;
                s.server[user] += 1;
                s.store[user] = s.server[user];
                s.members.push(update(Some(user)));
            }
            Action::PowerLevels => {
                s.changes += 1;
                s.reasons += 1;
                s.server[LEVELS] += 1;
                s.store[LEVELS] = s.server[LEVELS];
                s.members.push(update(None));
            }
            Action::Gap => {
                s.changes += 1;
                s.reasons += 1;
                s.server[0] += 1;
                s.missing = true;
                s.gaps += 1;
            }
            Action::HearMembers => {
                let update = s.members.remove(0);
                s.levels_heard |= matches!(
                    update,
                    RoomMembersUpdate::Partial {
                        power_levels_changed: true,
                        ..
                    }
                );
                s.pending.members(&update, s.now);
            }
            Action::HearGap => {
                s.gaps -= 1;
                s.pending.left_out(s.now);
            }
            Action::Due => {
                s.now = s.now.max(s.pending.due().unwrap());
                match s.pending.take(s.now) {
                    Change::Everybody => {
                        s.pending.reading(s.now);
                        s.gaps = 0;
                        s.reading = Some(Reading::Asked);
                        s.full_reads += 1;
                        s.levels_heard = false;
                        s.last_read = s.now;
                    }
                    Change::Only(users) => {
                        for (index, user) in USERS.iter().enumerate() {
                            if users.iter().any(|changed| changed.as_str() == *user) {
                                s.patched |= s.shown[index] != s.store[index];
                                s.shown[index] = s.store[index];
                            }
                        }
                    }
                }
            }
            Action::Answer => {
                if std::mem::take(&mut s.missing) {
                    s.store = s.server;
                }
                s.members.clear();
                s.reading = Some(Reading::Stored);
            }
            Action::Read => {
                s.shown = s.store;
                s.reading = None;
            }
            Action::Wait => {
                s.now += GAP_PAUSE;
                s.waited = true;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the list shows what the server has",
                "◇□ shown = server",
                |_, s: &State| s.shown == s.server,
            ),
            Rule::always(
                "only gaps and power levels have everybody read",
                "□ full_reads ≤ reasons",
                |_, s: &State| s.full_reads <= s.reasons,
            ),
            Rule::step(
                "gaps have everybody read once a minute at most",
                "□ (full_reads′ > full_reads ∧ ¬levels_heard ⇒ now′ − last_read ≥ GAP_PAUSE)",
                |_, before: &State, _, after: &State| {
                    after.full_reads == before.full_reads
                        || before.levels_heard
                        || after.now - before.last_read >= GAP_PAUSE
                },
            ),
            Rule::possible(
                "a changed member shows without reading everybody",
                "∃◇ patched",
                |_, s: &State| s.patched,
            ),
        ]
    }
}

#[test]
fn the_open_list_ends_up_true_and_reads_little() {
    check(&Panel);
}
