//! Exhaustive check of debounced off-thread settings persistence, retries,
//! failures and synchronous flushes in every interleaving.

use std::path::PathBuf;

use diddy_spec::{Model, Rule, check};

use super::*;

const MAX_EDITS: u8 = 2;

struct Persistence;

#[derive(Clone, Debug)]
struct State {
    /// Latest in-memory value (0 = initial, 1..=MAX_EDITS = edits).
    current: u8,
    /// Value currently persisted on disk.
    disk: u8,
    /// Whether disk writes succeed right now.
    disk_writable: bool,
    toggles: u8,
    flushes: u8,
    retries: u8,
    dismisses: u8,
    file: SettingsFile,
    queue: SaveQueue,
    gate: GateState,
    /// Pending debounce timer tokens that have not fired yet (including stale
    /// tokens that raced with cancellation).
    timers: Vec<u64>,
    /// Spawned background writes waiting to acquire the write gate.
    bg_pending: Vec<(SaveTicket, u8)>,
    /// Background writes that finished under the gate and await UI delivery.
    bg_done: Vec<(SaveTicket, WriteOutcome)>,
    /// Witnesses for `Rule::possible`.
    skipped_stale: bool,
    recovered_by_retry: bool,
    coalesced_while_in_flight: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Edit,
    Timer(usize),
    BgRun(usize),
    BgDeliver(usize),
    Flush,
    Retry,
    Dismiss,
    ToggleDisk,
}

impl State {
    fn drive(&mut self, action: SaveAction) {
        match action {
            SaveAction::None => {}
            SaveAction::Debounce(token) => self.timers.push(token),
            SaveAction::Write(ticket) => self.bg_pending.push((ticket, self.current)),
        }
    }
}

impl Model for Persistence {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            current: 0,
            disk: 0,
            disk_writable: true,
            toggles: 0,
            flushes: 0,
            retries: 0,
            dismisses: 0,
            file: SettingsFile {
                path: PathBuf::new(),
                read: Read::Fine,
                not_saved: false,
                dismissed: false,
            },
            queue: SaveQueue::default(),
            gate: GateState::default(),
            timers: Vec::new(),
            bg_pending: Vec::new(),
            bg_done: Vec::new(),
            skipped_stale: false,
            recovered_by_retry: false,
            coalesced_while_in_flight: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for idx in 0..s.timers.len() {
            actions.push(Action::Timer(idx));
        }
        for idx in 0..s.bg_pending.len() {
            actions.push(Action::BgRun(idx));
        }
        for idx in 0..s.bg_done.len() {
            actions.push(Action::BgDeliver(idx));
        }
        if s.current < MAX_EDITS {
            actions.push(Action::Edit);
        }
        if s.flushes < 1 && (s.current > 0 || s.queue.in_flight.is_some()) {
            actions.push(Action::Flush);
        }
        if s.retries < 1 && s.file.problem() == Some(SettingsProblem::NotSaved) {
            actions.push(Action::Retry);
        }
        if s.dismisses < 1 && s.file.problem().is_some() {
            actions.push(Action::Dismiss);
        }
        if s.toggles < 2 {
            actions.push(Action::ToggleDisk);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Timer(_) | Action::BgRun(_) | Action::BgDeliver(_)
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Edit => {
                s.current += 1;
                let next = s.queue.mark_dirty();
                s.drive(next);
            }
            Action::Timer(idx) => {
                let token = s.timers.remove(idx);
                let had_in_flight = s.queue.in_flight.is_some();
                let next = s.queue.timer_fired(token);
                if had_in_flight && s.queue.write_due {
                    s.coalesced_while_in_flight = true;
                }
                s.drive(next);
            }
            Action::BgRun(idx) => {
                let (ticket, value) = s.bg_pending.remove(idx);
                let writable = s.disk_writable;
                let disk = &mut s.disk;
                let outcome = s.gate.run_locked(ticket, false, || {
                    if writable {
                        *disk = value;
                        true
                    } else {
                        false
                    }
                });
                if outcome == WriteOutcome::Skipped {
                    s.skipped_stale = true;
                }
                s.bg_done.push((ticket, outcome));
            }
            Action::BgDeliver(idx) => {
                let (ticket, outcome) = s.bg_done.remove(idx);
                let was_not_saved = s.file.not_saved;
                let (applied, next) = s.queue.write_finished(ticket, outcome);
                if let Some(written) = applied {
                    s.file.record_save(written);
                    if was_not_saved && written {
                        s.recovered_by_retry = true;
                    }
                }
                s.drive(next);
            }
            Action::Flush => {
                s.flushes += 1;
                if let Some(ticket) = s.queue.prepare_flush() {
                    let writable = s.disk_writable;
                    let value = s.current;
                    let disk = &mut s.disk;
                    let outcome = s.gate.run_locked(ticket, true, || {
                        if writable {
                            *disk = value;
                            true
                        } else {
                            false
                        }
                    });
                    if let Some(written) = s.queue.finish_flush(ticket, outcome) {
                        s.file.record_save(written);
                    }
                }
            }
            Action::Retry => {
                s.retries += 1;
                let next = s.queue.request_immediate();
                s.drive(next);
            }
            Action::Dismiss => {
                s.dismisses += 1;
                s.file.dismiss();
            }
            Action::ToggleDisk => {
                s.toggles += 1;
                s.disk_writable = !s.disk_writable;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "older snapshot never overwrites newer disk value",
                "□ (disk′ ≥ disk)",
                |_, before: &State, _, after: &State| after.disk >= before.disk,
            ),
            Rule::step(
                "flush on writable disk persists latest value",
                "□ (flush ∧ writable ⇒ disk′ = current ∧ ¬not_saved′)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Flush)
                        || !before.disk_writable
                        || (after.disk == after.current && !after.file.not_saved)
                },
            ),
            Rule::step(
                "stale timer does not trigger a write",
                "□ (stale_timer ⇒ bg_pending′ = bg_pending)",
                |_, before: &State, action: &Action, after: &State| {
                    let Action::Timer(idx) = *action else {
                        return true;
                    };
                    let token = before.timers[idx];
                    before.queue.is_current_debounce(token)
                        || after.bg_pending.len() == before.bg_pending.len()
                },
            ),
            Rule::step(
                "stale completion leaves file state unchanged",
                "□ (stale_delivery ⇒ file′ = file)",
                |_, before: &State, action: &Action, after: &State| {
                    let Action::BgDeliver(idx) = *action else {
                        return true;
                    };
                    let (ticket, _) = before.bg_done[idx];
                    before.queue.in_flight == Some(ticket) || after.file == before.file
                },
            ),
            Rule::always(
                "persisted revision never exceeds disk",
                "□ (persisted_revision ≤ disk)",
                |_, s: &State| s.queue.persisted_revision <= u64::from(s.disk),
            ),
            Rule::settled(
                "settled state has no silent data loss",
                "◇□ (not_saved ∨ disk = current)",
                |_, s: &State| s.file.not_saved || s.disk == s.current,
            ),
            Rule::possible(
                "stale background write is skipped after flush",
                "∃◇ skipped_stale",
                |_, s: &State| s.skipped_stale,
            ),
            Rule::possible(
                "failure recovers via retry",
                "∃◇ recovered_by_retry",
                |_, s: &State| s.recovered_by_retry,
            ),
            Rule::possible(
                "edit during active write coalesces into follow-up",
                "∃◇ coalesced_while_in_flight",
                |_, s: &State| s.coalesced_while_in_flight,
            ),
        ]
    }
}

#[test]
fn settings_persistence_preserves_latest_state_in_every_order() {
    check(&Persistence);
}
