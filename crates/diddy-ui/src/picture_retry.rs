//! Asks again for the pictures of all caches that could not be loaded: see
//! [`crate::picture_retry_model`]. A picture is loaded when a view draws it,
//! so asking again means to redraw the views that show it.

use diddy_core::{CoreEvent, SyncState};
use gpui::{App, EntityId, Global, Task};
use web_time::{Duration, Instant};

use crate::media_budget::Key;
use crate::picture_retry_model::{Outcome, Retries};
use crate::state::AppState;
use crate::waiting::{self, Waiting};

struct Missing {
    retries: Retries<Key>,
    waiting: Waiting<Key>,
    started: Instant,
    /// Redraws the next ones, and when.
    timer: Option<(u64, Task<()>)>,
    /// [`schedule`] runs at the end of this update.
    scheduling: bool,
}

impl Default for Missing {
    fn default() -> Self {
        Self {
            retries: Retries::default(),
            waiting: Waiting::default(),
            started: Instant::now(),
            timer: None,
            scheduling: false,
        }
    }
}

impl Missing {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl Global for Missing {}

pub fn init(cx: &mut App) {
    let state = AppState::global(cx);
    cx.subscribe(&state, |_, event: &CoreEvent, cx| {
        if matches!(event, CoreEvent::Connected) {
            start_over(cx);
        }
    })
    .detach();
    // Another account, whose server is there.
    let mut account = None;
    cx.observe(&state, move |state, cx| {
        let state = state.read(cx);
        let shown = state.core_generation();
        if state.sync == SyncState::Running && account.replace(shown) != Some(shown) {
            start_over(cx);
        }
    })
    .detach();
}

fn start_over(cx: &mut App) {
    let missing = cx.default_global::<Missing>();
    let now = missing.now_ms();
    missing.retries.start_over(now);
    schedule_soon(cx);
}

/// Whether `key`, which `view` draws and no cache has, may be loaded now. If
/// not, `view` is redrawn when it may.
pub fn may_load(key: &Key, view: Option<EntityId>, cx: &mut App) -> bool {
    let missing = cx.default_global::<Missing>();
    let now = missing.now_ms();
    if missing.retries.may_load(key, now) {
        return true;
    }
    missing.waiting.wait(key.clone(), view);
    schedule_soon(cx);
    false
}

/// Notes what became of `key`.
pub fn loaded<T>(key: &Key, outcome: &Outcome<T>, cx: &mut App) {
    let missing = cx.default_global::<Missing>();
    let now = missing.now_ms();
    match outcome {
        Outcome::Ready(_) | Outcome::Broken => missing.retries.arrived(key),
        Outcome::Missing => missing.retries.not_loaded(key.clone(), now),
    }
    schedule_soon(cx);
}

/// `key` came, but nothing showed it any more, so it was not kept.
pub fn unloaded(key: &Key, cx: &mut App) {
    cx.default_global::<Missing>().retries.arrived(key);
    schedule_soon(cx);
}

/// Whether `key` did not come the last time it was asked for, also while it
/// is asked for again.
pub fn is_missing(key: &Key, cx: &mut App) -> bool {
    cx.default_global::<Missing>().retries.is_missing(key)
}

/// Once for all pictures a frame draws.
fn schedule_soon(cx: &mut App) {
    let missing = cx.default_global::<Missing>();
    if !std::mem::replace(&mut missing.scheduling, true) {
        cx.defer(schedule);
    }
}

fn schedule(cx: &mut App) {
    let missing = cx.default_global::<Missing>();
    missing.scheduling = false;
    let now = missing.now_ms();
    let Some(wait) = missing.retries.next_ms(now) else {
        missing.timer = None;
        return;
    };
    let at = now + wait;
    if missing.timer.as_ref().is_some_and(|(due, _)| *due <= at) {
        // It looks again then.
        return;
    }
    let timer = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(wait))
            .await;
        cx.update(|cx| {
            // Not from inside its own drop.
            if let Some((_, done)) = cx.default_global::<Missing>().timer.take() {
                done.detach();
            }
            redraw_due(cx);
        });
    });
    cx.default_global::<Missing>().timer = Some((at, timer));
}

fn redraw_due(cx: &mut App) {
    let missing = cx.default_global::<Missing>();
    let now = missing.now_ms();
    for key in missing.retries.take_due(now) {
        let redraw = cx.default_global::<Missing>().waiting.arrived(&key);
        waiting::redraw(redraw, cx);
    }
    schedule_soon(cx);
}
