//! Keeps the newest messages of the top rooms ready, see [`crate::warm_rooms_model`].

use std::time::Duration;

use diddy_core::RoomMessages;
use gpui::Context;

use super::TimelineView;

/// How long after a change of the room list: a start and a burst of messages change it many times
/// in a row.
const SETTLED: Duration = Duration::from_millis(1500);
/// How long to wait again while a room is being opened.
const OPENING: Duration = Duration::from_millis(300);
/// Between two rooms, so that whatever the user does comes first.
const PAUSE: Duration = Duration::from_millis(50);

impl TimelineView {
    /// The room list has changed: reads what is new in a moment. Does not wait for it to rest, which
    /// a busy account never does.
    pub(super) fn warm_soon(&mut self, cx: &mut Context<Self>) {
        if self.warm_timer.is_none() {
            self.warm_after(SETTLED, cx);
        }
    }

    fn warm_after(&mut self, wait: Duration, cx: &mut Context<Self>) {
        self.warm_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| this.warm_next(cx)).ok();
        }));
    }

    fn warm_next(&mut self, cx: &mut Context<Self>) {
        self.warm_timer = None;
        if self.load.is_opening() {
            return self.warm_after(OPENING, cx);
        }
        let state = self.state.read(cx);
        if !self.left_rooms.are_of(state.own_user_id()) {
            let account = state.own_user_id().map(str::to_owned);
            self.left_rooms.belong_to(account.as_deref());
            self.warm.clear();
        }
        if state.own_user_id().is_none() {
            return;
        }
        let Some(room_id) = self.warm.next(&state.rooms, self.room_id.as_deref()) else {
            return;
        };
        let request = state.core().room_preview_messages(room_id.clone());
        let account = state.own_user_id().map(str::to_owned);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let wanted = this.warm.done(&room_id);
                tracing::debug!(target: "diddy::opening", room_id, wanted, "read ahead");
                match result {
                    Ok(room) if wanted && this.left_rooms.are_of(account.as_deref()) => {
                        this.keep_warm(room_id, room)
                    }
                    Ok(_) => {}
                    Err(err) => tracing::debug!("reading a room ahead failed: {err:#}"),
                }
                this.warm_after(PAUSE, cx);
            })
            .ok();
        })
        .detach();
    }

    fn keep_warm(&mut self, room_id: String, room: RoomMessages) {
        if !room.messages.is_empty() {
            self.left_rooms.offer(room_id, room.into());
        }
    }
}
