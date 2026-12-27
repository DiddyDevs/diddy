//! Starts the sync afresh where the SDK would wait for long: when its connection is gone and
//! nothing says so, and when the network is back only some time after a wake.
//!
//! The sync asks the server for news and waits up to half a minute for the answer. Over a
//! connection that died no answer and no error comes: the SDK gives up after a minute (HTTP/2
//! notices sooner), in the browser never. A server it could not reach it asks again after half a
//! second, then one, two and four, and each of these attempts can hang for another half a minute
//! if it began before the network was there.
//!
//! All of it goes through [`SyncControl::woke`](crate::sync_state::SyncControl::woke), so that a
//! stopped sync stays stopped.

use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use crate::tasks::time::{Instant, sleep_until};
use futures_util::stream::FuturesUnordered;
use futures_util::{Stream, StreamExt};
use matrix_sdk_ui::sync_service::State;
use tracing::info;

#[cfg(test)]
mod spec;

/// The step in which [`Silence`] counts. Counting steps and not time leaves out the time in which
/// the app was suspended: that is one step, however long it was.
const TICK: Duration = Duration::from_secs(10);

/// A sync that has not answered for this many [`TICK`]s, so for 40 to 50 seconds, is dead: the
/// server answers after half a minute even if there is no news.
const SILENT: u32 = 5;

/// How many [`TICK`]s, five minutes, pass before a silent sync is started afresh once more. It
/// costs little then should a server be that slow, and a restart not help.
const REST: u32 = 30;

/// How often the server is asked after a wake whether it can be reached.
const KNOCK: Duration = Duration::from_secs(1);

/// How often at most, so for a minute.
const KNOCKS: u32 = 60;

/// How many [`KNOCK`]s a sync that runs gets to answer by itself once the server can be reached.
const PATIENCE: u32 = 5;

/// Notices that a running sync is silent for longer than it can be.
///
/// Only once it has worked for a while: the first answers after a start can take a slow server
/// long, and a sync that is started afresh begins with them again.
#[derive(Clone, Debug, Default)]
struct Silence {
    /// [`TICK`]s since the first answer, up to [`SILENT`].
    answering: Option<u32>,
    /// An answer came that long after the first one: the server has answered requests that wait
    /// for news.
    works: bool,
    /// [`TICK`]s since the last answer, up to [`SILENT`].
    silent: u32,
    /// [`TICK`]s in which it says nothing, see [`REST`].
    rest: u32,
}

impl Silence {
    /// The sync was started, or stopped, or failed.
    fn began(&mut self) {
        let rest = self.rest;
        *self = Self::default();
        self.rest = rest;
    }

    fn answered(&mut self) {
        let answering = *self.answering.get_or_insert(0);
        self.works |= answering >= SILENT;
        self.silent = 0;
    }

    /// A [`TICK`] of a running sync has passed. Whether to start it afresh.
    fn tick(&mut self) -> bool {
        self.answering = self.answering.map(|ticks| (ticks + 1).min(SILENT));
        self.silent = (self.silent + 1).min(SILENT);
        self.rest = self.rest.saturating_sub(1);
        let dead = self.works && self.silent >= SILENT && self.rest == 0;
        if dead {
            self.began();
            self.rest = REST;
        }
        dead
    }
}

/// Finds out when the network is back after a wake.
///
/// A wake starts the sync afresh at once, but the Wi-Fi often needs a few seconds more. So the
/// server is asked something small every second until it answers. That starts the sync afresh once
/// more, unless it got through by itself.
#[derive(Clone, Debug, Default)]
enum Knocks {
    #[default]
    Off,
    /// The server has not answered yet, after this many knocks.
    Knocking(u32),
    /// It has. The sync says that it runs, and has had this many [`KNOCK`]s to answer.
    Reached(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    /// Ask the server. The first time is right after the sync was started.
    Knock { first: bool },
    /// Start the sync afresh.
    Restart,
}

impl Knocks {
    fn woke(&mut self) {
        *self = Self::Knocking(0);
    }

    /// The sync got through.
    fn answered(&mut self) {
        *self = Knocks::Off;
    }

    /// A [`KNOCK`] has passed.
    fn tick(&mut self, running: bool) -> Option<Act> {
        match *self {
            Self::Off => None,
            Self::Knocking(sent) if sent < KNOCKS => {
                *self = Self::Knocking(sent + 1);
                let first = sent == 0;
                Some(Act::Knock { first })
            }
            Self::Knocking(_) => self.end(None),
            Self::Reached(waited) if running && waited < PATIENCE => {
                *self = Self::Reached(waited + 1);
                None
            }
            Self::Reached(_) => self.end(Some(Act::Restart)),
        }
    }

    /// The server answered a knock.
    fn reached(&mut self, first: bool, running: bool) -> Option<Act> {
        if !matches!(self, Self::Knocking(_)) {
            return None;
        }
        if !running {
            // The SDK would only ask again after a pause.
            return self.end(Some(Act::Restart));
        }
        if first {
            // The network was there all along, for the sync as well.
            return self.end(None);
        }
        // The sync may still wait for a connection it asked for before the network was there.
        *self = Self::Reached(0);
        None
    }

    fn end(&mut self, act: Option<Act>) -> Option<Act> {
        *self = Self::Off;
        act
    }
}

/// The sync and its server, as [`watch`] uses them.
pub(crate) trait Link {
    /// Ends with the next answer that the sync gets.
    fn answered(&self) -> impl Future<Output = ()> + crate::tasks::SendOutsideWasm;
    /// Whether the server can be reached now. Ends after a few seconds at most.
    fn reachable(&self) -> impl Future<Output = bool> + crate::tasks::SendOutsideWasm;
    /// Starts the sync afresh if it is meant to run, and gets rid of dead connections.
    fn renew(&self) -> impl Future<Output = ()> + crate::tasks::SendOutsideWasm;
    /// Only starts the sync afresh if it is meant to run.
    fn restart(&self) -> impl Future<Output = ()> + crate::tasks::SendOutsideWasm;
}

/// Starts the sync afresh whenever `woken` changes, and when [`Silence`] or [`Knocks`] say so.
///
/// `states` are those of the sync service, and must have been subscribed before it is started.
pub(crate) async fn watch(
    link: impl Link,
    mut states: impl Stream<Item = State> + Unpin,
    mut woken: tokio::sync::watch::Receiver<()>,
) {
    let mut silence = Silence::default();
    let mut knocks = Knocks::default();
    let mut running = false;
    let mut tick_at = Instant::now() + TICK;
    let mut knock_at = Instant::now();
    let mut asked = FuturesUnordered::new();
    let mut answer = pin!(link.answered());
    loop {
        let mut woke = false;
        let mut act = None;
        tokio::select! {
            // What the sync has reached by itself counts before anything done to it.
            biased;
            state = states.next() => {
                let Some(state) = state else { break };
                running = matches!(state, State::Running);
                silence.began();
            }
            () = &mut answer => {
                answer.set(link.answered());
                if running {
                    silence.answered();
                }
                knocks.answered();
            }
            changed = woken.changed() => {
                if changed.is_err() {
                    break;
                }
                woke = true;
            }
            Some(knock) = asked.next() => {
                let (first, reachable): (bool, bool) = knock;
                if reachable {
                    act = knocks.reached(first, running);
                }
            }
            () = async move { sleep_until(tick_at).await }, if running => {
                tick_at = Instant::now() + TICK;
                woke = silence.tick();
                if woke {
                    info!("the sync has been silent for too long, starting it afresh");
                }
            }
            () = async move { sleep_until(knock_at).await }, if !matches!(knocks, Knocks::Off) => {
                knock_at = Instant::now() + KNOCK;
                act = knocks.tick(running);
            }
        }
        if woke {
            link.renew().await;
            // A wake during that is the same one: a browser tells of the network and of the tab.
            woken.mark_unchanged();
            // An answer until now was one to the sync from before.
            answer.set(link.answered());
            asked.clear();
            knocks.woke();
            knock_at = Instant::now();
        }
        match act {
            Some(Act::Knock { first }) => {
                let link = &link;
                asked.push(async move { (first, link.reachable().await) });
            }
            Some(Act::Restart) => {
                info!("the server can be reached again, starting the sync afresh");
                link.restart().await;
            }
            None => {}
        }
        if matches!(knocks, Knocks::Off) {
            asked.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures_util::stream;
    use tokio::sync::Notify;
    use tokio::time::sleep;

    use super::*;

    type Calls = Arc<Mutex<Vec<(u128, &'static str)>>>;

    /// A sync that answers when the test says so. Its server can be reached from `up_at` on; who
    /// asks before that waits until the timeout.
    struct Fake {
        began: Instant,
        up_at: Duration,
        answers: Arc<Notify>,
        calls: Calls,
    }

    impl Fake {
        fn new(up_at: u64) -> Self {
            Self {
                began: Instant::now(),
                up_at: Duration::from_millis(up_at),
                answers: Arc::default(),
                calls: Calls::default(),
            }
        }

        fn note(&self, call: &'static str) {
            let at = self.began.elapsed().as_millis();
            self.calls.lock().unwrap().push((at, call));
        }
    }

    impl Link for Fake {
        async fn answered(&self) {
            self.answers.notified().await;
        }

        async fn reachable(&self) -> bool {
            let up = self.began.elapsed() >= self.up_at;
            if !up {
                sleep(Duration::from_secs(4)).await;
            }
            up
        }

        async fn renew(&self) {
            self.note("renew");
        }

        async fn restart(&self) {
            self.note("restart");
        }
    }

    /// What is done to a sync that comes into `states` and answers at `answers`, each at its
    /// milliseconds from the start, within the first 1000 seconds. `woken`: with a wake at 0.
    async fn done(
        up_at: u64,
        woken: bool,
        states: Vec<(u64, State)>,
        answers: Vec<u64>,
    ) -> Vec<(u128, &'static str)> {
        let link = Fake::new(up_at);
        let began = link.began;
        let calls = link.calls.clone();
        let notify = link.answers.clone();
        let at = move |ms| sleep_until(began + Duration::from_millis(ms));
        let states = stream::iter(states).then(move |(ms, state)| async move {
            at(ms).await;
            state
        });
        let states = Box::pin(states.chain(stream::once(async move {
            at(1_000_000).await;
            State::Idle
        })));
        let (wakes, receiver) = tokio::sync::watch::channel(());
        if woken {
            wakes.send_replace(());
        }
        let answering = async {
            for ms in answers {
                at(ms).await;
                notify.notify_waiters();
            }
        };
        tokio::join!(watch(link, states, receiver), answering);
        calls.lock().unwrap().clone()
    }

    #[tokio::test(start_paused = true)]
    async fn a_sync_that_falls_silent_is_started_afresh_once() {
        // The last answer comes after a minute. No other follows, also not after the new start.
        let answers = vec![200, 30_300, 60_400];
        assert_eq!(
            done(0, false, vec![(0, State::Running)], answers).await,
            [(110_000, "renew")]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_sync_that_answers_is_left_alone() {
        let quiet = (0..34).map(|n| 200 + n * 30_100).collect();
        assert!(
            done(0, false, vec![(0, State::Running)], quiet)
                .await
                .is_empty()
        );
        let busy = (0..1000).map(|n| 200 + n * 1000).collect();
        assert!(
            done(0, false, vec![(0, State::Running)], busy)
                .await
                .is_empty()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_answers_may_take_long() {
        for answers in [vec![], vec![200], vec![100_000], vec![200, 30_000]] {
            assert!(
                done(0, false, vec![(0, State::Running)], answers)
                    .await
                    .is_empty()
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_offline_sync_starts_within_a_second_after_the_network_is_back() {
        let states = vec![(0, State::Running), (1600, State::Offline)];
        // It would ask again by itself after 9.1 seconds.
        assert_eq!(
            done(5200, true, states, vec![]).await,
            [(0, "renew"), (6000, "restart")]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_sync_that_hangs_since_the_wake_gets_a_moment_first() {
        let running = vec![(0, State::Running)];
        assert_eq!(
            done(5200, true, running.clone(), vec![]).await,
            [(0, "renew"), (12_000, "restart")]
        );
        // It gets through by itself.
        assert_eq!(done(5200, true, running, vec![7000]).await, [(0, "renew")]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_wake_with_the_network_there_starts_the_sync_once() {
        assert_eq!(
            done(0, true, vec![(0, State::Running)], vec![]).await,
            [(0, "renew")]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_server_is_not_asked_for_ever() {
        let states = vec![(0, State::Running), (1600, State::Offline)];
        assert_eq!(done(70_000, true, states, vec![]).await, [(0, "renew")]);
    }
}
