//! A finger on messages that moves any way, lifts, is taken away and leaves momentum, while
//! sheets come and go, the message is deleted, the setting turns the swipe around and frames are
//! drawn, in every order.

use diddy_spec::{Model, Rule, check};
use web_time::Instant;

use super::*;

const EVENTS: u8 = 6;

/// How far one move of the finger goes.
const FAR: f32 = 40.;

struct Phone;

#[derive(Clone, Debug, Default)]
struct State {
    swipe: Swipe,
    layers: u64,
    /// The setting: messages are dragged to the right, and it has been changed.
    right: bool,
    turned: bool,
    /// The message the finger came down on is still there.
    deleted: bool,
    finger: bool,
    momentum: bool,
    events: u8,
    /// What this finger has done, kept beside the code under test.
    seen: Seen,
    /// A reply that no finger asked for.
    stray_reply: bool,
    /// A finger that scrolled, or that began elsewhere, moved a row or was taken.
    stole: bool,
    /// Momentum or a step of a swipe went on to the list.
    leaked: bool,
    /// Two ticks without the finger having gone back in between.
    ticked_twice: bool,
    replied: bool,
}

/// The finger as the spec sees it.
#[derive(Clone, Copy, Debug, Default)]
struct Seen {
    /// It came down on a message, away from the edge.
    on_message: bool,
    /// The way to swipe when it came down.
    right: bool,
    /// How it moved first.
    swipes: Option<bool>,
    travel: f32,
    /// The layers when it came down.
    layers: u64,
    /// It was taken away, or a second finger or a sheet ended it.
    over: bool,
    /// It has ticked and not gone back below the threshold since.
    ticked: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// On a message, or elsewhere, or at the edge.
    Touch {
        on_message: bool,
        at_edge: bool,
    },
    Right,
    Left,
    Down,
    Lift,
    Fling,
    Coast,
    Stop,
    Cancel,
    /// A second finger.
    Pinch,
    /// Something is laid over the screen or goes away.
    Layer,
    Delete,
    /// The setting changes, here or on another device.
    Turn,
    Frame,
}

impl State {
    fn heard(&mut self, step: &Step) {
        let is_swipe = self.seen.on_message && self.seen.swipes == Some(true);
        if step.taken && !is_swipe {
            self.stole = true;
        }
        if !step.taken && is_swipe {
            self.leaked = true;
        }
        if step.tick {
            self.ticked_twice |= self.seen.ticked;
            self.seen.ticked = true;
        }
    }

    fn move_by(&mut self, by: (f32, f32)) {
        if self.finger {
            let along = if self.seen.right { by.0 } else { -by.0 };
            self.seen.swipes.get_or_insert(along > by.1.abs());
            if self.seen.swipes == Some(true) {
                self.seen.travel += along;
                if self.seen.travel < THRESHOLD - DISARM_MARGIN {
                    self.seen.ticked = false;
                }
                self.seen.over |= self.seen.layers != self.layers;
            }
        }
        let step = self.swipe.moved(by, self.layers);
        self.heard(&step);
    }

    /// The finger or the momentum is done.
    fn lift(&mut self) {
        let asked = self.finger
            && self.seen.on_message
            && self.seen.swipes == Some(true)
            && !self.seen.over
            && self.seen.layers == self.layers
            && self.seen.travel >= THRESHOLD - DISARM_MARGIN
            && !self.deleted;
        let deleted = self.deleted;
        let step = self.swipe.lift((0., 0.), self.layers, |_| !deleted);
        if step.reply.is_some() {
            self.stray_reply |= !asked;
            self.replied = true;
        }
        self.heard(&step);
    }
}

impl Model for Phone {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        // Frames are drawn while something is on its way.
        if s.swipe.back.is_some() {
            actions.push(Action::Frame);
        }
        if s.layers == 0 {
            actions.push(Action::Layer);
        }
        if !s.deleted {
            actions.push(Action::Delete);
        }
        if !s.turned {
            actions.push(Action::Turn);
        }
        let more = s.events < EVENTS;
        if s.finger {
            if more {
                actions.extend([Action::Right, Action::Left, Action::Down]);
            }
            actions.extend([Action::Lift, Action::Fling, Action::Cancel, Action::Pinch]);
        } else {
            if more {
                for (on_message, at_edge) in [(true, false), (false, false), (true, true)] {
                    actions.push(Action::Touch {
                        on_message,
                        at_edge,
                    });
                }
                if s.momentum {
                    actions.push(Action::Coast);
                }
            }
            if s.momentum {
                actions.push(Action::Stop);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Lift | Action::Stop | Action::Frame)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Touch {
                on_message,
                at_edge,
            } => {
                s.events += 1;
                // It catches the momentum, which ends first.
                if std::mem::take(&mut s.momentum) {
                    s.lift();
                }
                s.finger = true;
                s.seen = Seen {
                    on_message: on_message && !at_edge,
                    right: s.right,
                    layers: s.layers,
                    ..Seen::default()
                };
                let from_left = if at_edge { EDGE } else { 100. };
                let under = on_message.then(|| "$a".to_owned());
                let toward = if s.right { Toward::Right } else { Toward::Left };
                s.swipe.start(under, from_left, toward, s.layers);
            }
            Action::Right => {
                s.events += 1;
                s.move_by((FAR, 0.));
            }
            Action::Left => {
                s.events += 1;
                s.move_by((-FAR, 0.));
            }
            Action::Down => {
                s.events += 1;
                // A pan is locked to the axis it began on.
                if s.seen.swipes != Some(true) {
                    s.move_by((0., FAR));
                }
            }
            Action::Lift | Action::Fling => {
                s.lift();
                s.finger = false;
                s.momentum = matches!(action, Action::Fling);
            }
            Action::Coast => {
                s.events += 1;
                s.move_by((-FAR, 0.));
            }
            Action::Stop => {
                s.momentum = false;
                s.lift();
            }
            Action::Cancel => {
                s.finger = false;
                s.seen.over = true;
                let step = s.swipe.cancel();
                s.heard(&step);
            }
            Action::Pinch => {
                s.seen.over = true;
                // Before it has moved, it never becomes a swipe.
                s.seen.swipes.get_or_insert(false);
                s.swipe.stop();
            }
            Action::Layer => s.layers += 1,
            Action::Delete => s.deleted = true,
            Action::Turn => {
                s.right = !s.right;
                s.turned = true;
            }
            Action::Frame => {
                s.swipe.frame(Instant::now(), true);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only a swipe let go past the threshold replies",
                "□ (reply ⇒ finger ∧ swipe ∧ far ∧ ¬over ∧ ¬deleted)",
                |_, s: &State| !s.stray_reply,
            ),
            Rule::always(
                "a finger that scrolls or began elsewhere is left alone",
                "□ (taken ⇒ swipe)",
                |_, s: &State| !s.stole,
            ),
            Rule::always(
                "what a swipe does never scrolls the list",
                "□ (swipe ⇒ taken)",
                |_, s: &State| !s.leaked,
            ),
            Rule::always(
                "one tick per passing of the threshold",
                "□ (tick ⇒ ¬ticked)",
                |_, s: &State| !s.ticked_twice,
            ),
            Rule::settled(
                "no row stays aside",
                "◇□ (offset = 0)",
                |_, s: &State| s.finger || s.swipe.pose("$a", false).is_none(),
            ),
            Rule::possible("a swipe replies", "∃◇ (reply)", |_, s: &State| {
                s.replied
            }),
        ]
    }
}

#[test]
fn only_a_swipe_replies_and_every_row_goes_back() {
    check(&Phone);
}
