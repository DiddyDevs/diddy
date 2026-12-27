//! Keeps the newest messages of the top rooms ready, see [`crate::warm_rooms_model`].

use diddy_core::RoomMessages;
use gpui::Context;
use web_time::{Duration, Instant};

use super::TimelineView;
use crate::warm_rooms_model::Next;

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
        self.warm_after(SETTLED, cx);
    }

    /// The window is active again: reads what has come meanwhile.
    pub(super) fn warm_again(&mut self, cx: &mut Context<Self>) {
        self.warm_after(PAUSE, cx);
    }

    /// Goes on after `wait`, unless that is planned sooner already.
    fn warm_after(&mut self, wait: Duration, cx: &mut Context<Self>) {
        if !self.warm.plan(Instant::now(), wait) {
            return;
        }
        self.warm_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| this.warm_next(cx)).ok();
        }));
    }

    fn warm_next(&mut self, cx: &mut Context<Self>) {
        self.warm_timer = None;
        self.warm.woke();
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
        let open = self.room_id.as_deref();
        let active = state.window_focused();
        let room_id = match self.warm.next(&state.rooms, open, active, Instant::now()) {
            Next::Read(room_id) => room_id,
            Next::Wait(rest) => return self.warm_after(rest, cx),
            Next::Nothing => return,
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
