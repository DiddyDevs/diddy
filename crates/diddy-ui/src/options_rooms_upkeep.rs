//! Keeps the options rooms in step in the background, as the previous
//! client's `useDiddyOptionsAutoJoin` does: joins the options room of every
//! joined space and, a while after the start, creates one in the user's own
//! spaces (see `diddy_core::options_rooms`). It runs a few seconds after
//! signing in, shortly after a space gets a new room or the user joins one,
//! and every ten minutes as a safety net.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use diddy_core::options_rooms::create_delay;
use diddy_core::{CoreEvent, SessionState};
use gpui::{Context, Entity};

use crate::state::AppState;

const FIRST_RUN: Duration = Duration::from_secs(3);
/// After joining a space or a room, its state needs a moment to arrive.
const SOON: Duration = Duration::from_secs(3);
const RECHECK: Duration = Duration::from_secs(10 * 60);

pub struct OptionsRoomsUpkeep {
    state: Entity<AppState>,
    /// From when this start may create rooms.
    create_from: Instant,
    running: bool,
    /// Something changed during a run: run once more afterwards.
    again: bool,
    soon: bool,
    /// Joined spaces at the last look, to notice a new one.
    spaces: usize,
}

/// A number in `0..1` that differs between starts and devices.
fn jitter() -> f64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    f64::from(nanos % 1_000_000) / 1_000_000.
}

impl OptionsRoomsUpkeep {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
            if matches!(event, CoreEvent::SpaceChildChanged { .. }) {
                this.run_soon(cx);
            }
        })
        .detach();
        // A space joined (here or elsewhere) may have an options room.
        cx.observe(&state, |this, state, cx| {
            let spaces = state.read(cx).spaces.len();
            if spaces > this.spaces {
                this.run_soon(cx);
            }
            this.spaces = spaces;
        })
        .detach();
        let create_after = create_delay(jitter());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_RUN).await;
            let Ok(()) = this.update(cx, |this, cx| this.run(cx)) else {
                return;
            };
            // The first run that may create rooms.
            cx.background_executor()
                .timer(create_after.saturating_sub(FIRST_RUN) + Duration::from_secs(1))
                .await;
            let Ok(()) = this.update(cx, |this, cx| this.run(cx)) else {
                return;
            };
            loop {
                cx.background_executor().timer(RECHECK).await;
                let Ok(()) = this.update(cx, |this, cx| this.run(cx)) else {
                    break;
                };
            }
        })
        .detach();
        let spaces = state.read(cx).spaces.len();
        Self {
            state,
            create_from: Instant::now() + create_after,
            running: false,
            again: false,
            soon: false,
            spaces,
        }
    }

    fn run_soon(&mut self, cx: &mut Context<Self>) {
        if self.soon {
            return;
        }
        self.soon = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SOON).await;
            this.update(cx, |this, cx| {
                this.soon = false;
                this.run(cx);
            })
            .ok();
        })
        .detach();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let signed_in = matches!(self.state.read(cx).session, SessionState::LoggedIn { .. });
        if !signed_in {
            return;
        }
        if self.running {
            self.again = true;
            return;
        }
        self.running = true;
        let create = Instant::now() >= self.create_from;
        let request = self.state.read(cx).core().options_rooms_upkeep(create);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.running = false;
                if let Err(err) = result {
                    tracing::debug!("options room upkeep failed: {err:#}");
                }
                if std::mem::take(&mut this.again) {
                    this.run(cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
