use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::FutureExt as _;
use tokio::sync::Semaphore;

use super::*;

struct Track;

impl LocalTrack for Track {
    fn capture_audio(&self, _: AudioFrame) -> BoxFuture<'_, Result<(), TrackError>> {
        async { Ok(()) }.boxed()
    }

    fn capture_video(&self, _: VideoFrame) -> Result<(), TrackError> {
        Ok(())
    }

    fn set_muted(&self, _: bool) {}

    fn send_layers(&self) -> BoxFuture<'_, Option<Vec<SendLayer>>> {
        async { None }.boxed()
    }
}

/// Publishes as [`LiveKit`] does: the newest track of a kind is there at once, and the caller
/// has it when `answers` lets them through.
struct Server {
    tracks: Mutex<BTreeMap<StreamKind, (LinkId, u64)>>,
    made: AtomicU64,
    answers: Semaphore,
}

impl Server {
    fn new() -> Self {
        Self {
            tracks: Mutex::default(),
            made: AtomicU64::new(0),
            answers: Semaphore::new(100),
        }
    }

    fn there(&self, kind: StreamKind) -> Option<(LinkId, u64)> {
        lock(&self.tracks).get(&kind).copied()
    }

    fn stop_answering(&self) {
        self.answers
            .forget_permits(self.answers.available_permits());
    }
}

impl Publisher for Server {
    async fn publish(
        &self,
        link: LinkId,
        options: &PublishOptions,
    ) -> Result<Arc<dyn LocalTrack>, PublishError> {
        let number = self.made.fetch_add(1, Ordering::Relaxed);
        lock(&self.tracks).insert(options.kind, (link, number));
        self.answers.acquire().await.unwrap().forget();
        Ok(Arc::new(Track))
    }

    async fn unpublish(&self, kind: StreamKind) {
        lock(&self.tracks).remove(&kind);
    }
}

use diddy_spec::{Model, Rule, check};

struct Handover;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Reconnect,
    Replace,
    Answer,
}

#[derive(Clone, Debug, Default)]
struct State {
    steps: Vec<Action>,
    started: u64,
    answered: u64,
    finished: usize,
}

impl Model for Handover {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for action in [Action::Reconnect, Action::Replace] {
            if !state.steps.contains(&action) {
                actions.push(action);
            }
        }
        if state.answered < state.started {
            actions.push(Action::Answer);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        true
    }

    fn apply(&self, state: &mut State, action: &Action) {
        // Futures cannot be cloned. Replay the clicks and replies to reach this state.
        state.steps.push(*action);
        let streams = Streams::default();
        let server = Server::new();
        let kind = StreamKind::Camera;
        let options = || PublishOptions::video(kind, (640, 480), false);
        let link = std::cell::Cell::new(LinkId(1));
        let current = || Some(link.get());
        streams
            .publish(&server, current, options())
            .now_or_never()
            .unwrap()
            .unwrap();
        server.stop_answering();
        let mut moving = Box::pin(streams.move_all(&server, current));
        let mut replacing = Box::pin(streams.publish(&server, current, options()));
        let (mut reconnect, mut replace) = (false, false);
        state.finished = 0;
        for step in &state.steps {
            match step {
                Action::Reconnect => {
                    link.set(LinkId(2));
                    reconnect = true;
                }
                Action::Replace => replace = true,
                Action::Answer => server.answers.add_permits(1),
            }
            // Either completion may wake the other waiter.
            for _ in 0..2 {
                if reconnect && moving.as_mut().now_or_never().is_some() {
                    reconnect = false;
                    state.finished += 1;
                }
                if replace && replacing.as_mut().now_or_never().is_some() {
                    replace = false;
                    state.finished += 1;
                }
            }
        }
        state.started = server.there(kind).unwrap().1;
        if *action == Action::Answer {
            state.answered += 1;
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "one publication per kind at a time",
                "□ started ≤ answered + 1",
                |_, s: &State| s.started <= s.answered + 1,
            ),
            Rule::settled(
                "both publications finish",
                "◇□ finished = 2",
                |_, s: &State| s.finished == 2,
            ),
        ]
    }
}

#[test]
fn replacement_waits_for_reconnect() {
    check(&Handover);
}
