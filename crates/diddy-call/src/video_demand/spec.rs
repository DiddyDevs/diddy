//! What a viewer sees of somebody's screen share while they come and go, make it larger and
//! smaller, and the sender's screen stands still: in every order of clicks, frames, timers and
//! messages to the call server.

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::view::Drawn;

const WHOLE: (u32, u32) = (2560, 1440);
/// In a tile, and on the whole screen.
const SIZES: [(u32, u32); 2] = [(800, 450), WHOLE];
/// The longest time in the rules, in seconds.
const HIDDEN: u8 = HIDDEN_AFTER.as_secs() as u8;

struct Watching {
    start: Instant,
    /// How often the viewer does something.
    clicks: u8,
    /// How often the sender's screen changes.
    changes: u8,
    seconds: u8,
}

#[derive(Clone, Debug)]
struct State {
    demand: VideoDemand,
    second: u8,
    clicks: u8,
    changes: u8,
    /// The size on the viewer's screen, while they look.
    looking: Option<(u32, u32)>,
    /// The last second in which they looked, and how often they went away.
    looked: Option<u8>,
    /// The last look the receiving task heard of. Whoever leaves in the moment before that is
    /// a picture's time, 66 ms, short of it.
    heard: Option<u8>,
    viewer: u32,
    /// When, how large and by which viewer it was painted last.
    painted: Option<(u8, (u32, u32), u32)>,
    /// The request in the slot.
    request: Option<(u8, (u32, u32), u32)>,
    /// The picture on the viewer's screen: which frame, and its size.
    picture: Option<(u8, (u32, u32))>,
    /// The frame we still have.
    held: Option<u8>,
    /// The last frame that reached us.
    newest: Option<u8>,
    /// The receiving task has something to look at.
    woken: bool,
    again_at: Option<Instant>,
    /// What the call server was asked for last, and has heard.
    asked: Wanted,
    messages: Vec<Wanted>,
    sending: bool,
    /// The sender's screen as it is now, which the server has not sent on yet.
    screen: u8,
    unsent: bool,
    /// The viewer went away when they had all of a frame, so it is gone.
    lost: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Look((u32, u32)),
    GoAway,
    ScreenChanges,
    /// The viewer's screen is drawn and asks for the next frame.
    Paint,
    TaskRuns,
    ServerHears,
    FrameArrives,
    SecondPasses,
}

impl Watching {
    fn at(&self, second: u8) -> Instant {
        self.start + Duration::from_secs(second.into())
    }

    fn task_is_due(&self, s: &State) -> bool {
        s.woken || s.again_at.is_some_and(|at| at <= self.at(s.second))
    }

    fn hidden(&self, s: &State) -> bool {
        s.looked.is_none_or(|looked| s.second - looked >= HIDDEN)
    }
}

impl Model for Watching {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            demand: VideoDemand::new(VideoSource::ScreenShare),
            second: 0,
            clicks: 0,
            changes: 0,
            looking: None,
            looked: None,
            heard: None,
            viewer: 0,
            painted: None,
            request: None,
            picture: None,
            held: None,
            newest: None,
            woken: false,
            again_at: None,
            asked: Wanted::Paused,
            messages: Vec::new(),
            sending: false,
            screen: 0,
            unsent: false,
            lost: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        // None so late that the clock stops before its consequences.
        let early = s.second + HIDDEN + 2 <= self.seconds;
        if early && s.clicks < self.clicks {
            actions.extend(
                SIZES
                    .into_iter()
                    .filter(|size| s.looking != Some(*size))
                    .map(Action::Look),
            );
            if s.looking.is_some() {
                actions.push(Action::GoAway);
            }
        }
        if early && s.changes < self.changes {
            actions.push(Action::ScreenChanges);
        }
        // Once a second is as good as fifteen times.
        let painted = |size| s.painted == Some((s.second, size, s.viewer));
        if s.looking.is_some_and(|size| !painted(size)) {
            actions.push(Action::Paint);
        }
        if self.task_is_due(s) {
            actions.push(Action::TaskRuns);
        }
        if !s.messages.is_empty() {
            actions.push(Action::ServerHears);
        }
        if s.sending && s.unsent {
            actions.push(Action::FrameArrives);
        }
        // Everything else takes far less than a second.
        let busy = actions.iter().any(|action| self.must_happen(action));
        if s.second < self.seconds && !busy {
            actions.push(Action::SecondPasses);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(
            action,
            Action::Look(_) | Action::GoAway | Action::ScreenChanges
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Look(size) => {
                s.clicks += 1;
                s.looking = Some(*size);
            }
            Action::GoAway => {
                s.clicks += 1;
                s.looking = None;
                s.lost |= s.picture.is_some() && s.held.is_none();
                s.picture = None;
                s.request = None;
                s.viewer += 1;
            }
            Action::ScreenChanges => {
                s.changes += 1;
                s.screen += 1;
                s.unsent = true;
            }
            Action::Paint => {
                let size = s.looking.expect("somebody looks");
                s.looked = Some(s.second);
                s.painted = Some((s.second, size, s.viewer));
                s.request = s.painted;
                s.woken = true;
            }
            Action::TaskRuns => {
                s.woken = false;
                s.heard = s.request.map(|(second, ..)| second).or(s.heard);
                let request = s.request.map(|(second, (width, height), viewer)| Request {
                    drawn: Drawn {
                        width,
                        height,
                        fills: false,
                    },
                    at: self.at(second),
                    viewer,
                });
                let step = s.demand.step(request, self.at(s.second));
                if let Some(size) = step.convert {
                    let frame = s.held.expect("there is a frame to convert");
                    s.picture = Some((frame, size));
                    s.request = None;
                    s.lost = false;
                }
                if !step.keep {
                    s.held = None;
                }
                s.again_at = step.again_at;
                if step.wanted != s.asked {
                    s.asked = step.wanted;
                    s.messages.push(step.wanted);
                }
            }
            Action::ServerHears => {
                let sending = s.messages.remove(0) != Wanted::Paused;
                // A stream that goes on starts with the whole picture.
                s.unsent |= sending && !s.sending;
                s.sending = sending;
            }
            Action::FrameArrives => {
                s.unsent = false;
                s.lost = false;
                s.demand.arrived(WHOLE);
                s.held = Some(s.screen);
                s.newest = Some(s.screen);
                s.woken = true;
            }
            Action::SecondPasses => s.second += 1,
        }
    }

    /// `size` is how large the viewer looks at the share, `picture` what they see, `sent` whether
    /// the server sends it, `away` for how long nobody has looked.
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "whoever looks is sent the share",
                "◇□ (size ⇒ sent)",
                |_, s: &State| s.looking.is_none() || s.sending,
            ),
            Rule::settled(
                "whoever looks sees the newest frame, as sharp as their screen shows it",
                "◇□ (size ∧ ¬lost ⇒ picture = newest ∧ |picture| ≥ size)",
                |_, s: &State| {
                    let Some(size) = s.looking.filter(|_| !s.lost) else {
                        return true;
                    };
                    s.picture
                        .is_some_and(|(frame, sharp)| Some(frame) == s.newest && sharp.0 >= size.0)
                },
            ),
            Rule::settled(
                "a share nobody has looked at for a while is not sent",
                "◇□ (away ≥ hidden ⇒ ¬sent)",
                |model, s: &State| !model.hidden(s) || !s.sending,
            ),
            Rule::step(
                "a short look elsewhere does not stop the share",
                "□ (time since the last look heard of < hidden ⇒ paused is not asked for)",
                |_, before: &State, _, after: &State| {
                    let paused = before.asked != Wanted::Paused && after.asked == Wanted::Paused;
                    !paused
                        || after
                            .heard
                            .is_some_and(|heard| after.second - heard >= HIDDEN)
                },
            ),
            Rule::settled(
                "nothing is kept of a share nobody looks at",
                "◇□ (away ≥ hidden ⇒ ¬held)",
                |model, s: &State| !model.hidden(s) || s.held.is_none(),
            ),
            Rule::possible(
                "a share is looked at again after it had stopped",
                "∃◇ (¬sent ∧ size ∧ newest)",
                |_, s: &State| !s.sending && s.looking.is_some() && s.newest.is_some(),
            ),
        ]
    }
}

#[test]
fn what_a_viewer_sees_of_a_share() {
    check(&Watching {
        start: Instant::now(),
        clicks: 4,
        changes: 2,
        seconds: 2 * HIDDEN + 2,
    });
}
