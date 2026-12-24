//! The room's messages once the settings stop covering them (#427): the room
//! timeline could stay blank until the room was selected again, so closing
//! the settings shows the room the way selecting it again does.

use gpui::Context;

use super::TimelineView;

impl TimelineView {
    /// Called when Settings or a page covers the room: clears this view's
    /// pinned `media_budget` keys so covered pictures and paused videos can
    /// be evicted while out of sight.
    pub fn covered(&mut self, cx: &mut Context<Self>) {
        crate::media_budget::leave_room(cx);
    }

    /// Called when the settings close over the room: streams the live
    /// timeline afresh. What was on screen before stays there meanwhile.
    pub fn uncovered(&mut self, cx: &mut Context<Self>) {
        if reload_when_uncovered(self.room_id.is_some(), self.focused) {
            if self.loaded
                && let Some(room_id) = self.room_id.clone()
            {
                // What shows stays until the new stream is there.
                self.awaits_snapshot = true;
                self.paginating = false;
                self.list.remeasure();
                self.open_live(room_id, cx);
            } else {
                self.back_to_live(cx);
            }
            cx.notify();
        }
    }
}

/// Whether the timeline is loaded again after a cover closed: only a live
/// timeline of an open room. One opened at an event (a search result, a
/// reply) keeps that event in view.
fn reload_when_uncovered(room_open: bool, focused: bool) -> bool {
    room_open && !focused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reloads_the_live_timeline_of_an_open_room() {
        assert!(reload_when_uncovered(true, false));
    }

    #[test]
    fn keeps_a_timeline_opened_at_an_event() {
        assert!(!reload_when_uncovered(true, true));
    }

    #[test]
    fn does_nothing_without_a_room() {
        assert!(!reload_when_uncovered(false, false));
        assert!(!reload_when_uncovered(false, true));
    }
}
