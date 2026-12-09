//! Cursor blinking for [`super::TextInput`].
//!
//! Adapted from `BlinkCursor` in GPUI Kit (gpui-base 0.13.0,
//! src/input/base/blink_cursor.rs), Copyright Longbridge, licensed under the
//! Apache License 2.0 (https://www.apache.org/licenses/LICENSE-2.0).
//! Changes: fixed timing without a theme policy or idle timeout; any activity
//! keeps the cursor visible for a full interval instead of a separate pause
//! delay; a cursor that was never started counts as visible.

use std::time::Duration;

use gpui::{Context, Task};

/// How long the cursor stays visible, then hidden.
pub const INTERVAL: Duration = Duration::from_millis(500);

pub struct BlinkCursor {
    hidden: bool,
    /// Bumped on every (re)start and stop, so a timer from an earlier cycle
    /// does nothing.
    epoch: usize,
    _task: Task<()>,
}

impl BlinkCursor {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            hidden: false,
            epoch: 0,
            _task: Task::ready(()),
        }
    }

    /// Whether a focused input should leave its cursor out of this frame.
    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// Shows the cursor and blinks it from now on. Call on focus and on any
    /// edit or cursor movement, so the cursor never vanishes while typing.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.epoch = self.epoch.wrapping_add(1);
        self.set_hidden(false, cx);
        self.schedule(self.epoch, cx);
    }

    /// Stops the timer, so an unfocused input doesn't repaint. Call on blur.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.epoch = self.epoch.wrapping_add(1);
        self._task = Task::ready(());
        self.set_hidden(false, cx);
    }

    fn set_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        if self.hidden != hidden {
            self.hidden = hidden;
            cx.notify();
        }
    }

    fn schedule(&mut self, epoch: usize, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(INTERVAL);
        self._task = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch {
                    this.set_hidden(!this.hidden, cx);
                    this.schedule(epoch, cx);
                }
            });
        });
    }
}
