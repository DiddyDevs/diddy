//! The window of a sound holds the right samples and never leaves the playing without sound, in
//! every order of seeks, jobs and deliveries of the decoder and samples that play.
//!
//! A file of 12 samples (each its own index) is decoded 2 samples at a time into a window of 7, so
//! that it has to drop what lies behind. The decoder takes its job, delivers a piece and finds the
//! end of the file in separate steps, so that seeks come between them.

use diddy_spec::{Model, Rule, check};

use super::*;

const SAMPLES: usize = 12;
const CHUNK: usize = 2;
const CAPACITY: usize = 7;
const NEAR: usize = 4;
/// Where the user may seek to.
const PLACES: [usize; 3] = [1, 6, 10];

struct Playing {
    seeks: u8,
}

#[derive(Clone, Debug)]
struct State {
    window: Window,
    /// The sample the playing takes next.
    position: usize,
    /// The piece the playing holds on to, with where it starts and how long it is.
    cache: Option<(usize, usize)>,
    /// Where the decoder decodes from; nothing while it waits.
    decoder: Option<usize>,
    /// The decoder asked what to do since it delivered last.
    asked: bool,
    seeks: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// The user seeks.
    Seek(usize),
    /// The decoder asks what to do.
    Take,
    /// The decoder delivers the piece it has decoded, or the end of the file.
    Deliver,
    /// The playing takes the next sample.
    Play,
}

impl State {
    fn job(&self) -> Option<usize> {
        match self.window.job() {
            Job::Wait => None,
            Job::Decode(at) => Some(at),
        }
    }

    fn cached(&self) -> bool {
        let Some((start, len)) = self.cache else {
            return false;
        };
        (start..start + len).contains(&self.position)
    }

    fn playable(&self) -> bool {
        self.cached() || matches!(self.window.find(self.position), Look::Piece(..))
    }
}

impl Model for Playing {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            window: Window::new(CAPACITY, NEAR),
            position: 0,
            cache: None,
            decoder: None,
            asked: true,
            seeks: 0,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.seeks < self.seeks {
            let places = PLACES.into_iter().filter(|place| *place != state.position);
            actions.extend(places.map(Action::Seek));
        }
        if !state.asked || state.job() != state.decoder {
            actions.push(Action::Take);
        }
        if state.asked && state.decoder.is_some() {
            actions.push(Action::Deliver);
        }
        if state.playable() {
            actions.push(Action::Play);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Seek(_))
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Seek(place) => {
                state.seeks += 1;
                state.position = place;
                state.window.want(place);
            }
            Action::Take => {
                state.decoder = state.job();
                state.asked = true;
            }
            Action::Deliver => {
                let Some(at) = state.decoder else {
                    return;
                };
                state.asked = false;
                if at >= SAMPLES {
                    state.window.end_at(at);
                    state.decoder = None;
                } else {
                    let to = (at + CHUNK).min(SAMPLES);
                    state.window.push(at, (at..to).map(|i| i as i16).collect());
                    state.decoder = Some(to);
                }
            }
            Action::Play => {
                if !state.cached()
                    && let Look::Piece(start, piece) = state.window.find(state.position)
                {
                    state.cache = Some((start, piece.len()));
                }
                state.position += 1;
                if !state.cached() {
                    state.window.want(state.position);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            holds_the_right_samples(),
            stays_bounded(),
            plays_to_the_end(),
            seeking_within_needs_no_decoding(),
            drops_what_lies_behind(),
        ]
    }
}

fn holds_the_right_samples() -> Rule<Playing> {
    Rule::always(
        "the window holds the right sample at every index",
        "□ ∀ i ∈ [start, end): window(i) = i",
        |_, state: &State| {
            let window = &state.window;
            window.end() <= SAMPLES
                && (window.start()..window.end()).all(|index| match window.find(index) {
                    Look::Piece(start, piece) => piece.get(index - start) == Some(&(index as i16)),
                    _ => false,
                })
        },
    )
}

fn stays_bounded() -> Rule<Playing> {
    Rule::always(
        "the window stays bounded",
        "□ end - start ≤ capacity + chunk",
        |_, state: &State| state.window.len() <= CAPACITY + CHUNK,
    )
}

fn plays_to_the_end() -> Rule<Playing> {
    Rule::settled(
        "the playing reaches the end",
        "◇□ the sound is over at the playing",
        |_, state: &State| matches!(state.window.find(state.position), Look::Over),
    )
}

fn seeking_within_needs_no_decoding() -> Rule<Playing> {
    Rule::step(
        "seeking within what is there needs no decoding again",
        "□ (seek(x) ∧ start ≤ x < end ⇒ job′ ≠ decode(x))",
        |_, before: &State, action: &Action, after: &State| match *action {
            Action::Seek(place) => {
                let held = (before.window.start()..before.window.end()).contains(&place);
                !held || after.job() != Some(place)
            }
            _ => true,
        },
    )
}

fn drops_what_lies_behind() -> Rule<Playing> {
    Rule::possible(
        "what lies behind the playing is dropped",
        "∃◇ start > 0",
        |_, state: &State| state.window.start() > 0,
    )
}

#[test]
fn a_sound_plays_through_a_window_that_is_smaller() {
    check(&Playing { seeks: 0 });
}

#[test]
fn a_sound_plays_through_when_the_user_seeks() {
    check(&Playing { seeks: 2 });
}
