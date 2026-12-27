//! Our membership with a homeserver that works through our requests in any order, loses some or
//! their answers, and sends the delayed leave when we do not report.

use diddy_spec::{Model, Rule, check};

use super::*;

/// What a request comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Works,
    NeverArrives,
    AnswerLost,
}

struct Call {
    format: Format,
    /// Whether the homeserver has delayed events.
    delays: bool,
    losses: u8,
    /// How often the content changes, and how often somebody joins the room.
    changes: u8,
    newcomers: u8,
    /// How often our computer sleeps for longer than the delay.
    sleeps: u8,
    clocks: u8,
}

#[derive(Clone, Debug)]
struct Held {
    id: u8,
    due: Duration,
    /// Whether we were told its id.
    known: bool,
}

#[derive(Clone, Debug)]
struct State {
    lifeline: Lifeline,
    now: Duration,
    requests: Vec<(Ask, LifelineStep)>,
    answers: Vec<(Ask, Result<Reply, Failure>, Option<u8>)>,
    /// The event of our membership in the room, and the one we last heard of.
    up: Option<u8>,
    heard: Option<u8>,
    held: Vec<Held>,
    ids: u8,
    lost: u8,
    changes: u8,
    newcomers: u8,
    sleeps: u8,
    clocks: u8,
    left_at: Option<Duration>,
    /// The homeserver sent a delayed leave while we were in the call.
    was_removed: bool,
    /// It did so while our membership was still on its way there.
    overtaken: bool,
    /// Leaving took so long that we no longer wait for what is on its way.
    gave_up: bool,
    /// We joined while a leave that we had given up was still to come.
    under_old_leave: bool,
}

#[derive(Clone, Debug)]
enum Action {
    Arrive(usize, Fate),
    Answer(usize),
    Hear,
    Change,
    Newcomer,
    Sleep,
    Clock,
    Leave,
}

fn at(now: Duration) -> Now {
    Now {
        running: now,
        wall_ms: millis(now),
    }
}

fn member(event: u8) -> Member {
    Member {
        id: "me".to_owned(),
        user_id: "@me:example.org".to_owned(),
        device_id: Some("PHONE".to_owned()),
        format: Format::State,
        event_id: event.to_string(),
        slot_id: String::new(),
        joined_at_ms: 0,
        expires_at_ms: None,
        transports: Vec::new(),
        intent: None,
        key_type: "",
    }
}

fn act(s: &mut State, act: impl FnOnce(&mut Lifeline, Now) -> Vec<(Ask, LifelineStep)>) {
    let steps = act(&mut s.lifeline, at(s.now));
    let armed = s.lifeline.armed.as_ref().map(|armed| armed.id.clone());
    for (_, step) in &steps {
        s.under_old_leave |= matches!(step, LifelineStep::Join { .. })
            && s.held
                .iter()
                .any(|held| held.known && Some(held.id.to_string()) != armed);
    }
    s.requests.extend(steps);
}

impl Call {
    fn serve(&self, s: &mut State, step: &LifelineStep) -> (Result<Reply, Failure>, Option<u8>) {
        let find = |s: &State, delay_id: &String| {
            s.held
                .iter()
                .position(|held| held.id.to_string() == *delay_id)
        };
        let result = match step {
            LifelineStep::Schedule { .. } if !self.delays => Err(Failure::Unsupported),
            LifelineStep::Schedule { after } => {
                s.ids += 1;
                s.held.push(Held {
                    id: s.ids,
                    due: s.now + *after,
                    known: false,
                });
                let delay_id = s.ids.to_string();
                return (Ok(Reply::Scheduled { delay_id }), Some(s.ids));
            }
            LifelineStep::Join { .. } => {
                s.ids += 1;
                s.up = Some(s.ids);
                let event_id = s.ids.to_string();
                Ok(Reply::Sent { event_id })
            }
            LifelineStep::Leave => {
                s.up = None;
                let event_id = String::new();
                Ok(Reply::Sent { event_id })
            }
            LifelineStep::Restart { delay_id } => match find(s, delay_id) {
                Some(index) => {
                    s.held[index].due = s.now + LEAVE_AFTER;
                    Ok(Reply::Done)
                }
                None => Err(Failure::Gone),
            },
            LifelineStep::SendNow { delay_id } => match find(s, delay_id) {
                Some(index) => {
                    s.held.remove(index);
                    s.up = None;
                    Ok(Reply::Done)
                }
                None => Err(Failure::Gone),
            },
            LifelineStep::Cancel { delay_id } => match find(s, delay_id) {
                Some(index) => {
                    s.held.remove(index);
                    Ok(Reply::Done)
                }
                None => Err(Failure::Gone),
            },
        };
        (result, None)
    }
}

fn pass(s: &mut State, now: Duration) {
    s.now = now;
    if s.held.iter().any(|held| held.due <= now) {
        s.held.retain(|held| now < held.due);
        s.was_removed |= s.up.is_some() && s.left_at.is_none();
        s.up = None;
        let is_join = |(_, step): &_| matches!(step, LifelineStep::Join { .. });
        s.overtaken |= s.requests.iter().any(is_join);
    }
}

impl Model for Call {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            lifeline: Lifeline::new(self.format, at(Duration::ZERO)),
            now: Duration::ZERO,
            requests: Vec::new(),
            answers: Vec::new(),
            up: None,
            heard: None,
            held: Vec::new(),
            ids: 0,
            lost: 0,
            changes: 0,
            newcomers: 0,
            sleeps: 0,
            clocks: 0,
            left_at: None,
            was_removed: false,
            overtaken: false,
            gave_up: false,
            under_old_leave: false,
        };
        act(&mut state, Lifeline::time);
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for index in 0..s.requests.len() {
            actions.push(Action::Arrive(index, Fate::Works));
            if s.lost < self.losses {
                actions.push(Action::Arrive(index, Fate::NeverArrives));
                actions.push(Action::Arrive(index, Fate::AnswerLost));
            }
        }
        actions.extend((0..s.answers.len()).map(Action::Answer));
        if s.heard != s.up {
            actions.push(Action::Hear);
        }
        if s.left_at.is_none() {
            actions.push(Action::Leave);
            if s.changes < self.changes {
                actions.push(Action::Change);
            }
            if s.newcomers < self.newcomers {
                actions.push(Action::Newcomer);
            }
            if s.sleeps < self.sleeps {
                actions.push(Action::Sleep);
            }
        }
        let quiet = s.requests.is_empty() && s.answers.is_empty() && s.heard == s.up;
        if self.must_happen_in(s) && quiet || s.clocks < self.clocks {
            actions.push(Action::Clock);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Arrive(_, Fate::Works) | Action::Answer(_) | Action::Hear | Action::Clock
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Arrive(index, fate) => {
                let (ask, step) = s.requests.remove(index);
                let lost = Err(Failure::Unreachable(String::new()));
                let (result, id) = match fate {
                    Fate::Works => self.serve(s, &step),
                    Fate::NeverArrives => (lost, None),
                    Fate::AnswerLost => {
                        let _ = self.serve(s, &step);
                        (lost, None)
                    }
                };
                s.lost += u8::from(fate != Fate::Works);
                s.answers.push((ask, result, id));
            }
            Action::Answer(index) => {
                let (ask, result, id) = s.answers.remove(index);
                for held in &mut s.held {
                    held.known |= Some(held.id) == id;
                }
                act(s, |lifeline, now| lifeline.answer(ask, result, now));
            }
            Action::Hear => {
                s.heard = s.up;
                let ours = s.heard.map(member);
                act(s, |lifeline, now| lifeline.room(ours.as_ref(), now));
            }
            Action::Change => {
                s.changes += 1;
                act(s, Lifeline::changed);
            }
            Action::Newcomer => {
                s.newcomers += 1;
                act(s, Lifeline::renew);
            }
            Action::Sleep => {
                s.sleeps += 1;
                let now = s.now + LEAVE_AFTER + Duration::from_secs(1);
                pass(s, now);
                act(s, Lifeline::time);
            }
            Action::Clock => {
                s.clocks = (s.clocks + 1).min(self.clocks);
                let due = s.held.iter().map(|held| held.due);
                let next = due.chain(s.lifeline.next_change()).min();
                pass(s, next.unwrap_or(s.now).max(s.now));
                act(s, Lifeline::time);
                s.gave_up |=
                    s.lifeline.is_over() && !(s.requests.is_empty() && s.answers.is_empty());
            }
            Action::Leave => {
                s.left_at = Some(s.now);
                act(s, Lifeline::leave);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "whoever leaves is gone, with nothing of theirs still to come",
                "◇□ (left ∧ answered in time ⇒ ¬up ∧ held = ∅ ∧ over)",
                |_, s: &State| {
                    s.left_at.is_none()
                        || s.gave_up
                        || (s.up.is_none() && s.held.is_empty() && s.lifeline.is_over())
                },
            ),
            Rule::settled(
                "whoever does not leave is in the call",
                "◇□ (¬left ⇒ up)",
                |_, s: &State| s.left_at.is_some() || s.up.is_some(),
            ),
            Rule::always(
                "while we are in the call, a leave is ready",
                "□ (up ∧ ¬left ∧ delays ∧ lost = 0 ∧ ¬overtaken ⇒ held ≠ ∅)",
                |model, s: &State| {
                    s.up.is_none()
                        || s.left_at.is_some()
                        || !model.delays
                        || s.lost > 0
                        || s.overtaken
                        || !s.held.is_empty()
                },
            ),
            Rule::settled(
                "after lost requests a leave is ready again",
                "◇□ (¬left ∧ delays ⇒ held ≠ ∅)",
                |model, s: &State| s.left_at.is_some() || !model.delays || !s.held.is_empty(),
            ),
            Rule::always(
                "a leave of an earlier join never removes a later one",
                "□ (join′ ⇒ ∀ h ∈ held: h = armed ∨ ¬known(h))",
                |_, s: &State| !s.under_old_leave,
            ),
            Rule::step(
                "leaving ends in time",
                "□ (left ∧ ¬over ⇒ now′ ≤ left_at + 45 s)",
                |_, before: &State, _, after: &State| {
                    before.lifeline.is_over()
                        || before
                            .left_at
                            .is_none_or(|left| after.now <= left + LEAVE_WITHIN)
                },
            ),
        ]
    }
}

impl Call {
    /// Whether time is bound to pass until something is done.
    fn must_happen_in(&self, s: &State) -> bool {
        if s.left_at.is_some() {
            return !s.lifeline.is_over() || !s.held.is_empty();
        }
        let lifeline = &s.lifeline;
        lifeline.wanted.is_some()
            || lifeline.seen_by.is_some()
            || !lifeline.replaced.is_empty()
            || lifeline.renew_at.is_some()
            || (lifeline.armed.is_none() && lifeline.delay.is_some())
    }
}

const PLAIN: Call = Call {
    format: Format::State,
    delays: true,
    losses: 0,
    changes: 0,
    newcomers: 0,
    sleeps: 0,
    clocks: 0,
};

#[test]
fn a_membership_survives_lost_requests() {
    check(&Call {
        losses: 2,
        clocks: 1,
        ..PLAIN
    });
}

#[test]
fn a_membership_comes_back_after_sleep() {
    check(&Call {
        losses: 1,
        sleeps: 1,
        ..PLAIN
    });
}

#[test]
fn a_membership_changes_and_its_leave_is_renewed() {
    check(&Call {
        format: Format::Sticky,
        losses: 1,
        changes: 1,
        newcomers: 1,
        ..PLAIN
    });
    // Answers that take longer than the pauses in between.
    check(&Call {
        format: Format::Sticky,
        changes: 1,
        newcomers: 1,
        clocks: 1,
        ..PLAIN
    });
}

#[test]
fn a_membership_without_delayed_events() {
    check(&Call {
        delays: false,
        losses: 2,
        changes: 1,
        clocks: 1,
        ..PLAIN
    });
}
