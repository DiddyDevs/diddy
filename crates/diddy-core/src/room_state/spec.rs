//! A kept invite never says something else than the store once the updates
//! about it have been taken in, in every order of sync responses, updates,
//! rebuilds and failed reads.

use diddy_spec::{Model, Rule, check};

use super::*;

/// One invite: what the store says, and what was read of it.
struct Invite;

/// How often the server says something new about the invite.
const CHANGES: u8 = 3;

/// How an update reaches `watch_rooms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Update {
    /// A sync response names the room.
    Sync,
    /// Only a room info update does.
    Info,
}

#[derive(Clone, Debug, Default)]
struct State {
    /// Which invite the store holds, `None` when there is none to answer.
    store: Option<u8>,
    changes: u8,
    /// Sent and not yet taken in.
    updates: Vec<Update>,
    kept: Option<u8>,
    shown: Option<u8>,
    /// One read fails.
    failed: bool,
    /// The last rebuild read the store.
    read: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// A new invite, or another one than before.
    Invited(Update),
    /// Accepted, declined or retracted.
    Gone(Update),
    /// A message, receipt or the like: nothing about the invite.
    Messages,
    TakeIn,
    /// By `watch_rooms`, or by anything else that sends the room state.
    Rebuild {
        fails: bool,
    },
}

fn room() -> OwnedRoomId {
    RoomId::parse("!invite:x.org").expect("room id")
}

fn summary(version: u8) -> InviteSummary {
    InviteSummary {
        room_id: room().to_string(),
        name: version.to_string(),
        avatar_url: None,
        kind: InviteKind::Room,
        inviter_id: None,
        inviter_name: None,
    }
}

/// The real `RoomReads`, holding what `state` says it holds.
fn reads(state: &State) -> RoomReads {
    let mut reads = RoomReads::default();
    if let Some(kept) = state.kept {
        reads.invites.insert(room(), summary(kept));
    }
    reads
}

fn version(invite: &InviteSummary) -> u8 {
    invite.name.parse().expect("version")
}

fn kept(reads: &RoomReads) -> Option<u8> {
    reads.known_invite(&room()).as_ref().map(version)
}

impl Model for Invite {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.changes < CHANGES {
            for update in [Update::Sync, Update::Info] {
                actions.push(Action::Invited(update));
                if s.store.is_some() {
                    actions.push(Action::Gone(update));
                }
            }
        }
        actions.push(Action::Messages);
        if !s.updates.is_empty() {
            actions.push(Action::TakeIn);
        }
        actions.push(Action::Rebuild { fails: false });
        if !s.failed && s.store.is_some() && s.kept.is_none() {
            actions.push(Action::Rebuild { fails: true });
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        // A rebuild is due only after an update: see `apply`.
        matches!(action, Action::TakeIn)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Invited(update) => {
                s.changes += 1;
                s.store = Some(s.changes);
                s.updates.push(update);
            }
            Action::Gone(update) => {
                s.changes += 1;
                s.store = None;
                s.updates.push(update);
            }
            Action::Messages => {
                let mut reads = reads(s);
                reads.apply_info(
                    &room(),
                    RoomInfoNotableUpdateReasons::LATEST_EVENT
                        | RoomInfoNotableUpdateReasons::READ_RECEIPT,
                );
                s.kept = kept(&reads);
            }
            Action::TakeIn => {
                let mut reads = reads(s);
                match s.updates.remove(0) {
                    Update::Sync => reads.forget(&room()),
                    Update::Info => {
                        reads.apply_info(&room(), RoomInfoNotableUpdateReasons::MEMBERSHIP);
                    }
                }
                s.kept = kept(&reads);
            }
            Action::Rebuild { fails } => {
                let mut reads = reads(s);
                let invited = s.store.is_some();
                reads.retain_invites(|_| invited);
                s.read = false;
                s.shown = s.store.map(|stored| {
                    if let Some(invite) = reads.known_invite(&room()) {
                        return version(&invite);
                    }
                    s.read = true;
                    // What a failed read gives lacks the change.
                    let read = if fails { 0 } else { stored };
                    reads.keep_invite(&room(), &summary(read), !fails);
                    read
                });
                s.failed |= fails;
                s.kept = kept(&reads);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a kept invite is the stored one or an update is on its way",
                "□ (kept ≠ ∅ ∧ store ≠ ∅ ∧ updates = ∅ ⇒ kept = store)",
                |_, s: &State| {
                    !s.updates.is_empty()
                        || s.kept
                            .zip(s.store)
                            .is_none_or(|(kept, store)| kept == store)
                },
            ),
            Rule::step(
                "an answered invite is dropped by the next rebuild",
                "□ (rebuild ∧ store = ∅ ⇒ kept′ = ∅)",
                |_, s: &State, action, after: &State| {
                    !matches!(action, Action::Rebuild { .. })
                        || s.store.is_some()
                        || after.kept.is_none()
                },
            ),
            Rule::step(
                "a rebuild of a kept invite reads nothing",
                "□ (rebuild ∧ kept ≠ ∅ ∧ store ≠ ∅ ⇒ ¬read′)",
                |_, s: &State, action, after: &State| {
                    !matches!(action, Action::Rebuild { .. })
                        || s.kept.is_none()
                        || s.store.is_none()
                        || !after.read
                },
            ),
            Rule::possible(
                "a rebuild shows the invite without reading it",
                "∃◇ (shown = store ≠ ∅ ∧ ¬read)",
                |_, s: &State| s.shown.is_some() && s.shown == s.store && !s.read,
            ),
        ]
    }
}

#[test]
fn a_kept_invite_is_the_stored_one() {
    check(&Invite);
}
