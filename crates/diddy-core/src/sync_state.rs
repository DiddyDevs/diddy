//! Running the sync service: when it is started and stopped, and what the UI
//! hears of its state.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use crate::tasks::time::{Instant, sleep, sleep_until};
use futures_util::{FutureExt, Stream, StreamExt};
use matrix_sdk_ui::sync_service::{State, SyncService};
use tokio::sync::{mpsc, oneshot};
use tracing::warn;

use crate::events::SyncState;

#[cfg(test)]
mod spec;

/// How long the sync has to keep running after it was offline before the UI
/// hears that it runs again.
pub(crate) const RUNNING_HOLD: Duration = Duration::from_secs(2);

/// A sync that ran this long before it failed worked: its failure is retried at
/// once.
const STABLE_RUN: Duration = Duration::from_secs(10);

/// The longest pause between two attempts of a sync that keeps failing.
const MAX_PAUSE: Duration = Duration::from_secs(30);

/// How long a sync has to have run before it is stopped. The SDK's `stop` only
/// reaches a sync that has begun to listen, which its two tasks do when they
/// first run. One that comes earlier is lost, and `stop` then waits for ever
/// for a sync that nobody told to end. Nothing shows from outside whether the
/// tasks have run, so they get time for it.
const LISTENING: Duration = Duration::from_millis(100);

/// How long to wait before stopping a running sync, if at all: what is left of
/// [`LISTENING`] after it `ran`, and all of it when nobody saw it begin.
fn wait_before_stop(ran: Option<Duration>) -> Option<Duration> {
    LISTENING
        .checked_sub(ran.unwrap_or_default())
        .filter(|left| !left.is_zero())
}

/// The UI's view of a sync service state.
pub(crate) fn sync_state(state: State) -> SyncState {
    match state {
        State::Idle | State::Terminated => SyncState::Idle,
        State::Running => SyncState::Running,
        State::Offline => SyncState::Offline,
        State::Error(err) => SyncState::Error(err.to_string()),
    }
}

/// Which states of the sync service the UI hears of, and when.
///
/// After an error the service counts as offline until the server answers
/// `/versions`, and then as running again. An error that lasts while the server
/// answers makes it go back and forth several times a second, and the bar above
/// the app with it.
#[derive(Clone, Debug, Default)]
struct Steady {
    /// The state reported last.
    reported: Option<SyncState>,
    /// A `Running` after `Offline` that has not lasted [`RUNNING_HOLD`] yet.
    holding: bool,
}

/// What to do about a new state.
struct Entered {
    report: Option<SyncState>,
    /// [`RUNNING_HOLD`] starts now; [`Steady::held`] is due at its end.
    start_hold: bool,
}

impl Steady {
    /// The service moved to `state`.
    fn entered(&mut self, state: SyncState) -> Entered {
        let hold = state == SyncState::Running && self.reported == Some(SyncState::Offline);
        let start_hold = hold && !self.holding;
        // Any other state ends the wait: the short `Running` is dropped.
        self.holding = hold;
        let report = if hold { None } else { self.report(state) };
        Entered { report, start_hold }
    }

    /// The held `Running` lasted long enough, or nothing more will come.
    fn held(&mut self) -> Option<SyncState> {
        if !std::mem::take(&mut self.holding) {
            return None;
        }
        self.report(SyncState::Running)
    }

    /// `state`, unless it was the last one reported.
    fn report(&mut self, state: SyncState) -> Option<SyncState> {
        if self.reported.as_ref() == Some(&state) {
            return None;
        }
        self.reported = Some(state.clone());
        Some(state)
    }
}

/// How fast a sync that keeps failing is tried again.
///
/// The service retries by itself as soon as the server answers `/versions`.
/// When the server does that but the sync fails for good, that is several
/// attempts a second. So after failures in quick succession the service is
/// stopped, and started again after a pause.
#[derive(Clone, Debug, Default)]
struct Pacer {
    /// The sync was started and nobody has stopped it since.
    wanted: bool,
    /// Failures in a row, each soon after the one before.
    failures: u32,
    /// The service is stopped until the pause ends.
    pausing: bool,
}

impl Pacer {
    /// Somebody starts the sync: the next failure is the first one again.
    fn start(&mut self) {
        *self = Self {
            wanted: true,
            ..Self::default()
        };
    }

    /// Somebody stops the sync: it stays stopped.
    fn stop(&mut self) {
        *self = Self::default();
    }

    /// The device was asleep, or the app suspended: whatever failed belongs to the time before.
    /// Whether to start the sync afresh; one that nobody wants stays stopped.
    fn woke(&mut self) -> bool {
        self.wanted.then(|| self.start()).is_some()
    }

    /// The service went offline after running for `ran`. With a pause, it is
    /// stopped now and started again when the pause ends; without, it is left
    /// to retry by itself.
    fn offline(&mut self, ran: Duration) -> Option<Duration> {
        if !self.wanted || self.pausing {
            return None;
        }
        if ran >= STABLE_RUN {
            self.failures = 0;
        }
        let pause = self.failures.checked_sub(1).map(|doubled| {
            Duration::from_secs(1u64.checked_shl(doubled).unwrap_or(u64::MAX)).min(MAX_PAUSE)
        });
        self.failures = self.failures.saturating_add(1);
        self.pausing = pause.is_some();
        pause
    }

    /// The pause is over. Whether to start the service.
    fn pause_ended(&mut self) -> bool {
        std::mem::take(&mut self.pausing)
    }
}

/// The parts of the sync service that [`drive`] uses.
pub(crate) trait Syncs {
    fn start(&self) -> impl Future<Output = ()> + crate::tasks::SendOutsideWasm;
    /// `ran` is how long it has run, if somebody saw it begin, see [`LISTENING`].
    fn stop(
        &self,
        ran: Option<Duration>,
    ) -> impl Future<Output = ()> + crate::tasks::SendOutsideWasm;
    /// The state it is in now.
    fn current(&self) -> State;
}

impl Syncs for Arc<SyncService> {
    async fn start(&self) {
        SyncService::start(self).await;
    }

    async fn stop(&self, ran: Option<Duration>) {
        if matches!(self.current(), State::Running)
            && let Some(left) = wait_before_stop(ran)
        {
            sleep(left).await;
        }
        SyncService::stop(self).await;
    }

    fn current(&self) -> State {
        self.state().get()
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Command {
    Start,
    Stop,
    /// See [`SyncControl::woke`].
    Woke,
}

/// A command and where to say that it is done.
pub(crate) type Request = (Command, oneshot::Sender<()>);

/// Starts and stops the sync, through [`drive`]: it alone may do so, or the end
/// of a pause could start a sync that was just stopped.
#[derive(Clone, Debug)]
pub(crate) struct SyncControl {
    requests: mpsc::UnboundedSender<Request>,
}

impl SyncControl {
    pub(crate) fn new() -> (Self, mpsc::UnboundedReceiver<Request>) {
        let (requests, received) = mpsc::unbounded_channel();
        (Self { requests }, received)
    }

    pub(crate) async fn start(&self) {
        self.send(Command::Start).await;
    }

    pub(crate) async fn stop(&self) {
        self.send(Command::Stop).await;
    }

    /// The device slept or the app was suspended. The request the sync waits for was sent over a
    /// connection that is gone, which nobody tells it: it would wait for its timeout, a minute.
    /// Starts it afresh if it is meant to run.
    pub(crate) async fn woke(&self) {
        self.send(Command::Woke).await;
    }

    async fn send(&self, command: Command) {
        let (done, is_done) = oneshot::channel();
        // Fails only when the session is over and `drive` with it.
        if self.requests.send((command, done)).is_ok() {
            let _ = is_done.await;
        }
    }
}

/// Runs `service` as `requests` say, paced by [`Pacer`], and reports its state
/// to `emit`: each at once, except that a `Running` after `Offline` is reported
/// only when it has lasted `running_hold` ([`RUNNING_HOLD`] in the app), and no
/// state twice in a row. While the service is stopped for a pause, the UI goes
/// on seeing it as offline.
///
/// `updates` must have been subscribed before this is called. Such a
/// subscriber only yields *changes* made after it was created. The service
/// moves to `Running` as soon as it is started, which can happen before the
/// task that watches it first runs; without reporting the current value first,
/// that change is lost and the UI stays on "connecting…" for as long as the
/// state does not change again (for an account without rooms, that is forever).
pub(crate) async fn drive(
    service: impl Syncs,
    mut updates: impl Stream<Item = State> + Unpin,
    mut requests: mpsc::UnboundedReceiver<Request>,
    running_hold: Duration,
    emit: impl Fn(SyncState),
) {
    let mut pacer = Pacer::default();
    let mut steady = Steady::default();
    let mut held_until = Instant::now();
    let mut paused_until = Instant::now();
    let mut running_since: Option<Instant> = None;
    let mut next = Some(service.current());
    loop {
        if let Some(state) = next.take() {
            let state = sync_state(state);
            let offline = state == SyncState::Offline;
            if state == SyncState::Running {
                // Also if it was running before: it has begun again by itself.
                running_since = Some(Instant::now());
            }
            let entered = steady.entered(state);
            if entered.start_hold {
                held_until = Instant::now() + running_hold;
            }
            if let Some(state) = entered.report {
                emit(state);
            }
            if offline {
                let ran = running_since
                    .take()
                    .map_or(Duration::ZERO, |since| since.elapsed());
                if let Some(pause) = pacer.offline(ran) {
                    warn!("the sync keeps failing, trying again in {pause:?}");
                    // It may be running again already.
                    service.stop(None).await;
                    paused_until = Instant::now() + pause;
                }
            }
        }
        tokio::select! {
            // A state that has arrived counts before the end of a wait.
            biased;
            Some((command, done)) = requests.recv() => {
                // What has arrived and nobody has looked at yet: it may have
                // begun again by itself just now. Its state is read below.
                if let Some(Some(State::Running)) = updates.next().now_or_never() {
                    running_since = None;
                }
                let ran = running_since.map(|since| since.elapsed());
                match command {
                    Command::Start => {
                        pacer.start();
                        service.start().await;
                    }
                    Command::Stop => {
                        pacer.stop();
                        service.stop(ran).await;
                    }
                    Command::Woke => {
                        if pacer.woke() {
                            service.stop(ran).await;
                            service.start().await;
                        }
                    }
                }
                running_since = None;
                // Also after a stop during a pause, which changes nothing
                // about the service but what the UI should see of it.
                next = Some(service.current());
                let _ = done.send(());
            }
            update = updates.next() => match update {
                // While paused, the service is only stopped by ourselves.
                Some(state) => next = (!pacer.pausing).then_some(state),
                None => break,
            },
            () = async move { sleep_until(held_until).await }, if steady.holding => {
                if let Some(state) = steady.held() {
                    emit(state);
                }
            }
            () = async move { sleep_until(paused_until).await }, if pacer.pausing => {
                if pacer.pause_ended() {
                    service.start().await;
                    next = Some(service.current());
                }
            }
        }
    }
    if let Some(state) = steady.held() {
        emit(state);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::pin::Pin;
    use std::sync::Mutex;

    use futures_util::stream;

    use super::*;

    /// A service whose state the test sets; `stop` and `start` note when they
    /// were called.
    struct Fake {
        current: State,
        calls: Calls,
        /// How long it had run at each stop, as it was told.
        ran: Ran,
        began: Instant,
    }

    type Calls = Arc<Mutex<Vec<(u128, &'static str)>>>;
    type Ran = Arc<Mutex<Vec<Option<u128>>>>;

    impl Fake {
        fn new(current: State) -> Self {
            Self {
                current,
                calls: Calls::default(),
                ran: Ran::default(),
                began: Instant::now(),
            }
        }

        fn note(&self, call: &'static str) {
            let at = self.began.elapsed().as_millis();
            self.calls.lock().unwrap().push((at, call));
        }
    }

    impl Syncs for Fake {
        async fn start(&self) {
            self.note("start");
        }

        async fn stop(&self, ran: Option<Duration>) {
            self.note("stop");
            let ran = ran.map(|ran| ran.as_millis());
            self.ran.lock().unwrap().push(ran);
        }

        fn current(&self) -> State {
            self.current.clone()
        }
    }

    async fn forward(
        current: State,
        updates: impl Stream<Item = State> + Unpin,
        emit: impl Fn(SyncState),
    ) {
        let (_control, requests) = SyncControl::new();
        drive(Fake::new(current), updates, requests, RUNNING_HOLD, emit).await;
    }

    fn collect(current: State, updates: Vec<State>) -> Vec<SyncState> {
        let seen = RefCell::new(Vec::new());
        forward(current, stream::iter(updates), |state| {
            seen.borrow_mut().push(state)
        })
        .now_or_never()
        .expect("a finite stream completes at once");
        seen.into_inner()
    }

    #[test]
    fn current_state_is_reported_before_any_update() {
        // The service was already started when the watcher subscribed.
        assert_eq!(collect(State::Running, vec![]), [SyncState::Running]);
    }

    #[test]
    fn updates_follow_the_current_state() {
        assert_eq!(
            collect(State::Idle, vec![State::Running, State::Offline]),
            [SyncState::Idle, SyncState::Running, SyncState::Offline]
        );
    }

    /// The states, each the given milliseconds after the one before it.
    fn timed(updates: Vec<(u64, State)>) -> Pin<Box<dyn Stream<Item = State>>> {
        Box::pin(stream::iter(updates).then(|(after, state)| async move {
            tokio::time::sleep(Duration::from_millis(after)).await;
            state
        }))
    }

    /// What is reported after `current`, with the milliseconds it took.
    async fn reported(current: State, updates: Vec<(u64, State)>) -> Vec<(u128, SyncState)> {
        let start = Instant::now();
        let seen = RefCell::new(Vec::new());
        forward(current, timed(updates), |state| {
            seen.borrow_mut().push((start.elapsed().as_millis(), state))
        })
        .await;
        seen.into_inner()
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_running_is_reported_at_once() {
        assert_eq!(
            reported(State::Idle, vec![(10, State::Running), (5000, State::Idle)]).await,
            [
                (0, SyncState::Idle),
                (10, SyncState::Running),
                (5010, SyncState::Idle)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn going_back_and_forth_shows_as_offline() {
        let mut updates = Vec::new();
        for _ in 0..20 {
            updates.push((250, State::Offline));
            updates.push((10, State::Running));
        }
        updates.push((250, State::Offline));
        assert_eq!(
            reported(State::Running, updates).await,
            [(0, SyncState::Running), (250, SyncState::Offline)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn running_after_offline_is_reported_once_it_has_held() {
        let updates = vec![
            (100, State::Offline),
            (100, State::Running),
            (1000, State::Offline),
            (100, State::Running),
            // Running twice does not start the wait afresh.
            (1500, State::Running),
            (5000, State::Offline),
        ];
        assert_eq!(
            reported(State::Running, updates).await,
            [
                (0, SyncState::Running),
                (100, SyncState::Offline),
                (3300, SyncState::Running),
                (7800, SyncState::Offline)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn another_state_ends_the_wait_at_once() {
        let updates = vec![
            (100, State::Offline),
            (100, State::Running),
            (100, State::Idle),
            (100, State::Running),
        ];
        assert_eq!(
            reported(State::Running, updates).await,
            [
                (0, SyncState::Running),
                (100, SyncState::Offline),
                (300, SyncState::Idle),
                (400, SyncState::Running)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_running_is_reported_when_the_updates_end() {
        let updates = vec![(100, State::Offline), (100, State::Running)];
        assert_eq!(
            reported(State::Running, updates).await,
            [
                (0, SyncState::Running),
                (100, SyncState::Offline),
                (200, SyncState::Running)
            ]
        );
    }

    #[test]
    fn a_sync_that_keeps_failing_is_tried_less_and_less_often() {
        let mut pacer = Pacer::default();
        pacer.start();
        let soon = Duration::from_millis(20);
        assert_eq!(pacer.offline(soon), None);
        let mut pauses = Vec::new();
        for _ in 0..8 {
            let pause = pacer.offline(soon).expect("a pause");
            pauses.push(pause.as_secs());
            assert!(pacer.pause_ended());
        }
        assert_eq!(pauses, [1, 2, 4, 8, 16, 30, 30, 30]);
        // Once it has worked, the next failure is retried at once again.
        assert_eq!(pacer.offline(STABLE_RUN), None);
    }

    #[test]
    fn however_often_it_failed_the_pause_stays_at_the_longest() {
        let mut pacer = Pacer {
            wanted: true,
            failures: u32::MAX,
            pausing: false,
        };
        assert_eq!(pacer.offline(Duration::ZERO), Some(MAX_PAUSE));
    }

    #[test]
    fn a_stopped_sync_is_not_paced() {
        let mut pacer = Pacer::default();
        assert_eq!(pacer.offline(Duration::ZERO), None);
        pacer.start();
        pacer.offline(Duration::ZERO);
        assert!(pacer.offline(Duration::ZERO).is_some());
        pacer.stop();
        assert!(!pacer.pause_ended());
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_sync_is_stopped_for_a_pause_and_stays_offline_for_the_ui() {
        let service = Fake::new(State::Running);
        let calls = service.calls.clone();
        let (control, requests) = SyncControl::new();
        let updates = timed(vec![
            (100, State::Offline),
            (10, State::Running),
            (10, State::Offline),
            // Its own stop.
            (10, State::Idle),
            (5000, State::Idle),
        ]);
        let seen = RefCell::new(Vec::new());
        let driver = drive(service, updates, requests, RUNNING_HOLD, |state| {
            seen.borrow_mut().push(state)
        });
        tokio::join!(driver, control.start());
        assert_eq!(
            *calls.lock().unwrap(),
            [(0, "start"), (120, "stop"), (1120, "start")]
        );
        assert_eq!(
            seen.into_inner()[..2],
            [SyncState::Running, SyncState::Offline]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn waking_starts_the_sync_afresh_only_while_it_is_wanted() {
        let service = Fake::new(State::Running);
        let calls = service.calls.clone();
        let (control, requests) = SyncControl::new();
        let updates = timed(vec![(10_000, State::Running)]);
        let commands = async {
            control.woke().await;
            control.start().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            control.woke().await;
            control.stop().await;
            control.woke().await;
        };
        tokio::join!(
            drive(service, updates, requests, RUNNING_HOLD, |_| {}),
            commands
        );
        assert_eq!(
            *calls.lock().unwrap(),
            [(0, "start"), (100, "stop"), (100, "start"), (100, "stop")]
        );
    }

    #[test]
    fn only_a_sync_that_has_just_begun_is_left_running_for_a_moment() {
        let ms = Duration::from_millis;
        assert_eq!(wait_before_stop(None), Some(LISTENING));
        assert_eq!(wait_before_stop(Some(Duration::ZERO)), Some(LISTENING));
        assert_eq!(wait_before_stop(Some(ms(30))), Some(ms(70)));
        assert_eq!(wait_before_stop(Some(LISTENING)), None);
        assert_eq!(wait_before_stop(Some(Duration::from_secs(60))), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_knows_when_the_sync_began() {
        let service = Fake::new(State::Running);
        let ran = service.ran.clone();
        let (control, requests) = SyncControl::new();
        // Its own start, at 5000.
        let updates = timed(vec![(5000, State::Running), (10_000, State::Running)]);
        let commands = async {
            control.start().await;
            tokio::time::sleep(Duration::from_millis(30)).await;
            // Starts it afresh.
            control.woke().await;
            tokio::time::sleep(Duration::from_millis(1000)).await;
            control.woke().await;
            tokio::time::sleep(Duration::from_millis(3990)).await;
            control.stop().await;
        };
        tokio::join!(
            drive(service, updates, requests, RUNNING_HOLD, |_| {}),
            commands
        );
        assert_eq!(*ran.lock().unwrap(), [Some(30), Some(1000), Some(20)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_sync_that_began_by_itself_unseen_gets_all_the_time() {
        let service = Fake::new(State::Running);
        let ran = service.ran.clone();
        let (control, requests) = SyncControl::new();
        let (states, mut changes) = mpsc::unbounded_channel();
        let updates = stream::poll_fn(move |cx| changes.poll_recv(cx));
        let commands = async move {
            control.start().await;
            tokio::time::sleep(Duration::from_secs(60)).await;
            // Both are there when `drive` looks the next time.
            states.send(State::Running).unwrap();
            control.stop().await;
        };
        tokio::join!(
            drive(service, updates, requests, RUNNING_HOLD, |_| {}),
            commands
        );
        assert_eq!(*ran.lock().unwrap(), [None]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_during_a_pause_ends_it() {
        let service = Fake::new(State::Running);
        let calls = service.calls.clone();
        let (control, requests) = SyncControl::new();
        let updates = timed(vec![
            (100, State::Offline),
            (10, State::Running),
            (10, State::Offline),
            (10_000, State::Idle),
        ]);
        let stop = async {
            control.start().await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            control.stop().await;
        };
        tokio::join!(
            drive(service, updates, requests, RUNNING_HOLD, |_| {}),
            stop
        );
        assert_eq!(
            *calls.lock().unwrap(),
            [(0, "start"), (120, "stop"), (500, "stop")]
        );
    }

    #[test]
    fn terminated_shows_as_idle() {
        assert_eq!(sync_state(State::Terminated), SyncState::Idle);
    }

    /// With the SDK's service: its tasks have not run when the stop comes.
    #[tokio::test]
    async fn a_sync_that_was_just_started_can_be_stopped() {
        use matrix_sdk::test_utils::mocks::MatrixMockServer;
        use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate, matchers::any};

        let server = MatrixMockServer::new().await;
        // Like a server without news.
        let no_news = ResponseTemplate::new(200).set_delay(Duration::from_secs(60));
        let client = server.client_builder().build().await;
        Mock::given(any())
            .respond_with(no_news)
            .mount(server.server())
            .await;
        let service = Arc::new(SyncService::builder(client).build().await.unwrap());

        Syncs::start(&service).await;
        let stopped =
            tokio::time::timeout(Duration::from_secs(10), Syncs::stop(&service, None)).await;
        assert!(stopped.is_ok(), "the stop is lost");
        assert_eq!(sync_state(service.current()), SyncState::Idle);
    }
}
