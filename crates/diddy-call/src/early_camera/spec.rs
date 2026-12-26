//! The picture sent is of the chosen camera, and no camera stays open that nobody wants, in
//! every order in which the call connects, the camera is switched off and on, another one is
//! picked and the call is left.

use diddy_spec::{Model, Rule, check};

use super::*;

const PICKS: u8 = 2;

/// Which camera, as [`EarlyCamera`] is told it.
type Device = Option<String>;

struct Join;

#[derive(Clone, Debug)]
struct State {
    /// The camera opened ahead: its value is the device that really is open.
    early: EarlyCamera<Device>,
    chosen: Device,
    /// The camera whose picture is sent.
    sending: Option<Device>,
    /// Every camera that is open.
    open: Vec<Device>,
    connected: bool,
    /// The host has not turned the camera on after the join yet.
    host_owes: bool,
    wanted: bool,
    left: bool,
    picks: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Connected,
    HostTurnsOn,
    Press,
    Pick,
    Leave,
}

impl State {
    fn close(&mut self, device: &Device) {
        if let Some(at) = self.open.iter().position(|open| open == device) {
            self.open.remove(at);
        }
    }

    /// What the actor does when the camera is turned on or off.
    fn set_camera(&mut self, on: bool) {
        let early = self.early.take();
        if on && self.sending.is_none() {
            self.sending = Some(early.unwrap_or_else(|| {
                self.open.push(self.chosen.clone());
                self.chosen.clone()
            }));
        } else if !on {
            for device in [early, self.sending.take()].into_iter().flatten() {
                self.close(&device);
            }
        }
    }
}

impl Model for Join {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            early: EarlyCamera::of(None, None),
            chosen: None,
            sending: None,
            open: vec![None],
            connected: false,
            host_owes: true,
            wanted: true,
            left: false,
            picks: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        if s.left {
            return Vec::new();
        }
        let mut actions = vec![Action::Leave];
        if !s.connected {
            actions.push(Action::Connected);
            return actions;
        }
        if s.host_owes {
            actions.push(Action::HostTurnsOn);
        } else {
            actions.push(Action::Press);
        }
        if s.picks < PICKS {
            actions.push(Action::Pick);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Connected | Action::HostTurnsOn)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Connected => s.connected = true,
            Action::HostTurnsOn => {
                s.host_owes = false;
                s.set_camera(true);
            }
            Action::Press => {
                s.wanted = !s.wanted;
                s.set_camera(s.wanted);
            }
            Action::Pick => {
                s.picks += 1;
                let next = match s.chosen {
                    None => Some("usb".to_owned()),
                    Some(_) => None,
                };
                if let Some(stale) = s.early.choose(&next) {
                    s.close(&stale);
                }
                let sending = s.sending.is_some();
                if sending {
                    s.set_camera(false);
                }
                s.chosen = next;
                if sending {
                    s.set_camera(true);
                }
            }
            Action::Leave => {
                s.left = true;
                // Whatever the call still holds is dropped with it.
                s.early = EarlyCamera::default();
                s.sending = None;
                s.open.clear();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the picture is of the chosen camera",
                "□ (sending ≠ ∅ ⇒ sending = chosen)",
                |_, s: &State| s.sending.as_ref().is_none_or(|sent| *sent == s.chosen),
            ),
            Rule::always(
                "only the chosen camera is open, and only while it is wanted",
                "□ (|open| ≤ 1 ∧ open ⊆ {chosen} ∧ (¬wanted ∨ left ⇒ open = ∅))",
                |_, s: &State| {
                    s.open.len() <= 1
                        && s.open.iter().all(|open| *open == s.chosen)
                        && ((s.wanted && !s.left) || s.open.is_empty())
                },
            ),
            Rule::settled(
                "a camera asked for is sent",
                "◇□ (wanted ∧ ¬left ⇒ sending = chosen)",
                |_, s: &State| s.left || !s.wanted || s.sending.as_ref() == Some(&s.chosen),
            ),
            Rule::possible(
                "another camera picked before the host turns it on is sent",
                "∃◇ (picks > 0 ∧ sending = chosen ≠ default)",
                |_, s: &State| s.chosen.is_some() && s.sending.as_ref() == Some(&s.chosen),
            ),
        ]
    }
}

#[test]
fn only_the_chosen_camera_is_open_and_sent() {
    check(&Join);
}
