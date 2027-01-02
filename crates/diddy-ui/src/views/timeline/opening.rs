//! How long a room takes to show its messages, for the log.

use diddy_core::{ItemKind, TimelineItem};
use gpui::Window;
use web_time::{Duration, Instant};

/// Also the target of the core's part (`DIDDY_LOG=diddy::opening=debug`).
const TARGET: &str = "diddy::opening";

/// Messages that fill a screen.
const FULL: usize = 12;

/// A room that takes longer than this is worth a line in every log.
const SLOW: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Opening {
    /// When the room was selected, until its messages have filled a screen.
    started: Option<Instant>,
    /// The messages of the last frame that was logged.
    messages: usize,
}

impl Opening {
    pub fn start(&mut self) {
        self.started = Some(Instant::now());
        self.messages = 0;
    }

    /// Notes a frame that shows `items`; `kept` are those from when the room was left.
    pub fn drawn(&mut self, room_id: &str, items: &[TimelineItem], kept: bool, window: &Window) {
        #[cfg(feature = "profiling")]
        {
            let events = items.iter().map(|item| &item.kind);
            let events = events.filter(|kind| matches!(kind, ItemKind::Event(_)));
            crate::profiling::mark("timeline", room_id, events.count());
        }
        let Some(started) = self.started else {
            return;
        };
        let messages = items
            .iter()
            .filter(|item| matches!(item.kind, ItemKind::Event(_)))
            .count();
        if messages <= self.messages {
            return;
        }
        let first = self.messages == 0;
        self.messages = messages;
        if messages >= FULL || started.elapsed() > SLOW * 30 {
            self.started = None;
        }
        let took = started.elapsed();
        if first && took >= SLOW {
            tracing::info!(target: TARGET, "a room showed its first messages after {took:?}");
        }
        if tracing::enabled!(target: TARGET, tracing::Level::DEBUG) {
            let room_id = room_id.to_owned();
            window.on_next_frame(move |_, _| {
                tracing::debug!(
                    target: TARGET,
                    room_id,
                    messages,
                    kept,
                    "drawn: built after {took:?}, on screen after {:?}",
                    started.elapsed()
                );
            });
        }
    }
}
