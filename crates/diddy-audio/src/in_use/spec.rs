//! Calls and recorders can open and close in either order. A failed open
//! releases the same guard as a completed stream.

use diddy_spec::{Model, Rule, check};

use super::*;

impl Clone for Open {
    fn clone(&self) -> Self {
        Self(std::array::from_fn(|i| {
            AtomicUsize::new(self.0[i].load(Ordering::SeqCst))
        }))
    }
}

#[derive(Clone, Debug, Default)]
struct State {
    open: Open,
    calls: usize,
    recorders: usize,
    feedback: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Start(Device),
    Stop(Device),
}

struct Capture;

impl Model for Capture {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for (device, count) in [(Device::Call, s.calls), (Device::Microphone, s.recorders)] {
            if count < 2 {
                actions.push(Action::Start(device));
            }
            if count > 0 {
                actions.push(Action::Stop(device));
            }
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let (Action::Start(device) | Action::Stop(device)) = *action;
        let count = match device {
            Device::Call => &mut s.calls,
            Device::Microphone => &mut s.recorders,
            Device::Speakers => unreachable!(),
        };
        match action {
            Action::Start(_) => {
                *count += 1;
                s.open.acquire(device);
                s.feedback = s.open.feedback();
            }
            Action::Stop(_) => {
                *count -= 1;
                s.open.release(device, || s.feedback = s.open.feedback());
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only calls without recorders allow feedback",
            "□ (feedback ⇔ calls > 0 ∧ recorders = 0)",
            |_, s: &State| s.feedback == (s.calls > 0 && s.recorders == 0),
        )]
    }
}

#[test]
fn feedback_follows_all_capture_lifetimes() {
    check(&Capture);
}

#[test]
fn failed_recorder_start_restores_feedback_without_reopening_the_call() {
    let open = Open::new();
    open.acquire(Device::Call);
    open.acquire(Device::Microphone);
    assert!(!open.feedback());

    let mut restored = false;
    open.release(Device::Microphone, || restored = open.feedback());
    assert!(restored);
}
