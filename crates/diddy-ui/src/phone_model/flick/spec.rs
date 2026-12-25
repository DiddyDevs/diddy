//! Pictures under one and two fingers, with taps, buttons and the system in between, in every
//! order.

use diddy_spec::{Model, Rule, check};

use super::*;

/// It begins at the last one, as the newest picture is what one mostly opens.
const PICTURES: u8 = 2;
const SCREEN_SIZE: Pair = (400., 800.);

/// How many things a person does, on a picture or on a video.
struct Pictures {
    steps: u8,
    zooms: bool,
}

#[derive(Clone, Debug)]
struct State {
    flick: Flick,
    /// Where the finger is from where it began.
    finger: Option<(i16, i16)>,
    fingers: bool,
    steps: u8,
    /// The picture on screen.
    at: u8,
    /// Taps whose time is not over.
    waiting: Vec<u32>,
    /// How many of them were the first one of a double tap.
    zoomed: u8,
    /// Whether the single taps so far are an odd number.
    bars_off: bool,
    left: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Touch,
    Move(i16, i16),
    Lift,
    /// The system takes the touch, as for a swipe from the edge or a second finger.
    Cancel,
    TwoFingers,
    Spread(u8),
    LiftBoth,
    /// No second tap came.
    TapOver(u32),
    /// The close button.
    Close,
    /// The full picture has another shape than the thumbnail.
    Arrives,
    /// Everything that glides gets where it goes.
    Frames,
}

fn start() -> Instant {
    static NOW: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *NOW.get_or_init(Instant::now)
}

fn beside(at: u8) -> Beside {
    Beside {
        previous: at > 0,
        next: at + 1 < PICTURES,
    }
}

const THUMBNAIL: Pair = (400., 300.);
const FULL: Pair = (400., 310.);

impl State {
    fn glides(&self) -> bool {
        let flick = &self.flick;
        [
            &flick.open,
            &flick.aside,
            &flick.pulled.0,
            &flick.pulled.1,
            &flick.zoom,
            &flick.pan.0,
            &flick.pan.1,
            &flick.bars,
        ]
        .into_iter()
        .any(Glide::is_moving)
    }
}

impl Model for Pictures {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut flick = Flick::default();
        flick.set_stage(Stage {
            screen: SCREEN_SIZE,
            picture: THUMBNAIL,
            zooms: self.zooms,
        });
        State {
            flick,
            finger: None,
            fingers: false,
            steps: 0,
            at: PICTURES - 1,
            waiting: Vec::new(),
            zoomed: 0,
            bars_off: false,
            left: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.left > 0 {
            return actions;
        }
        if s.glides() || s.flick.leaving {
            actions.push(Action::Frames);
        }
        if s.finger.is_some() {
            actions.extend([Action::Lift, Action::Cancel]);
        }
        if s.fingers {
            actions.push(Action::LiftBoth);
        }
        actions.extend(s.waiting.iter().copied().map(Action::TapOver));
        if s.steps < self.steps {
            if let Some((x, y)) = s.finger {
                for (by_x, by_y) in [(-350, 0), (350, 0), (0, 300)] {
                    actions.push(Action::Move(x + by_x, y + by_y));
                }
            } else {
                actions.push(Action::Touch);
            }
            if s.fingers {
                actions.extend([Action::Spread(50), Action::Spread(200)]);
            } else {
                actions.push(Action::TwoFingers);
            }
            actions.push(Action::Close);
            if s.flick.stage.picture == THUMBNAIL {
                actions.push(Action::Arrives);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Frames | Action::Lift | Action::LiftBoth | Action::TapOver(_)
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let beside = beside(s.at);
        let now = start();
        match *action {
            Action::Touch => {
                s.steps += 1;
                s.finger = Some((0, 0));
                s.flick.touch(TouchPhase::Started, (0., 0.), beside, now);
            }
            Action::Move(x, y) => {
                s.steps += 1;
                s.finger = Some((x, y));
                let to = (x.into(), y.into());
                s.flick.touch(TouchPhase::Moved, to, beside, now);
            }
            Action::Lift | Action::Cancel => {
                let (x, y) = s.finger.take().unwrap_or_default();
                let phase = match action {
                    Action::Lift => TouchPhase::Ended,
                    _ => TouchPhase::Cancelled,
                };
                let rested = now + Duration::from_secs(1);
                let to = (x.into(), y.into());
                match s.flick.touch(phase, to, beside, rested) {
                    Some(Did::Next) => s.at += 1,
                    Some(Did::Previous) => s.at = s.at.wrapping_sub(1),
                    Some(Did::Tap) => match s.flick.tapped((0., 0.)) {
                        Some(tap) => s.waiting.push(tap),
                        None if self.zooms => s.zoomed += 1,
                        None => s.bars_off ^= true,
                    },
                    None => {}
                }
            }
            Action::TwoFingers => {
                s.steps += 1;
                s.fingers = true;
                s.flick.pinch(TouchPhase::Started, 1., (100., 50.));
            }
            Action::Spread(percent) => {
                s.steps += 1;
                let factor = f32::from(percent) / 100.;
                s.flick.pinch(TouchPhase::Moved, factor, (100., 50.));
            }
            Action::LiftBoth => {
                s.fingers = false;
                s.flick.pinch(TouchPhase::Ended, 1., (0., 0.));
            }
            Action::TapOver(tap) => {
                s.waiting.retain(|waits| *waits != tap);
                s.flick.tap_over(tap);
                // Unless the second one came in time.
                s.bars_off ^= s.zoomed == 0;
                s.zoomed = s.zoomed.saturating_sub(1);
            }
            Action::Close => {
                s.steps += 1;
                s.flick.leave();
            }
            Action::Arrives => {
                s.steps += 1;
                s.flick.set_stage(Stage {
                    picture: FULL,
                    ..s.flick.stage
                });
            }
            Action::Frames => {
                s.flick.frame(now, true);
                s.left += u8::from(s.flick.has_left());
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "it never goes past the first or the last picture",
                "□ (0 ≤ at < pictures)",
                |_, s: &State| s.at < PICTURES,
            ),
            Rule::step(
                "a finger that lets a picture in leaves no jump",
                "□ (at′ ≠ at ⇒ aside′ − aside = at′ − at ∧ zoom′ = 1)",
                |_, before: &State, _, after: &State| {
                    let turned = f32::from(after.at) - f32::from(before.at);
                    let aside = after.flick.aside.at() - before.flick.aside.at();
                    turned == 0. || ((aside - turned).abs() < 0.001 && after.flick.zoom() == 1.)
                },
            ),
            Rule::step(
                "one that is on its way out stays on it",
                "□ (leaving ⇒ leaving′ ∧ at′ = at)",
                |_, before: &State, _, after: &State| {
                    !before.flick.leaving || (after.flick.leaving && after.at == before.at)
                },
            ),
            Rule::step(
                "a finger does nothing while two of them zoom",
                "□ (fingers ∧ (Move ∨ Lift ∨ Cancel) ⇒ place′ = place)",
                |model, before: &State, action, after: &State| {
                    let one = matches!(action, Action::Move(..) | Action::Lift | Action::Cancel);
                    let place = |s: &State| s.flick.clone().frame(start(), false);
                    !(one && before.fingers && model.zooms) || place(before) == place(after)
                },
            ),
            Rule::settled(
                "a picture that stays fills its place, and none is stuck between two",
                "◇□ (leaving ∨ (aside = 0 ∧ pulled = 0 ∧ 1 ≤ zoom ≤ most ∧ pan within the edges))",
                |_, s: &State| {
                    let flick = &s.flick;
                    let (pan, most) = (flick.pan_at(), flick.most_pan(flick.zoom.at()));
                    flick.leaving
                        || (flick.aside.at() == 0.
                            && flick.pulled.0.at() == 0.
                            && flick.pulled.1.at() == 0.
                            && (1. ..=ZOOM_MAX).contains(&flick.zoom.at())
                            && pan.0.abs() <= most.0 + 0.01
                            && pan.1.abs() <= most.1 + 0.01)
                },
            ),
            Rule::settled(
                "one that is put away is gone at last",
                "◇□ (left = leaving)",
                |_, s: &State| s.left == u8::from(s.flick.leaving),
            ),
            Rule::settled(
                "every single tap shows or hides the bars, and a double tap does not",
                "◇□ (left ∨ (bars = 0 ⇔ single taps are odd))",
                |_, s: &State| s.left > 0 || s.flick.bars_show() != s.bars_off,
            ),
            Rule::possible(
                "one can go to the other picture",
                "∃◇ (at = 0)",
                |_, s: &State| s.at == 0,
            ),
            Rule::possible("one can put it away", "∃◇ left", |_, s: &State| {
                s.left > 0
            }),
        ]
    }
}

#[test]
fn a_picture_under_fingers_ends_in_its_place_or_is_gone() {
    check(&Pictures {
        steps: 4,
        zooms: true,
    });
}

#[test]
fn so_does_a_video() {
    check(&Pictures {
        steps: 4,
        zooms: false,
    });
}
