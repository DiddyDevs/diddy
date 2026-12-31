//! Messages leave the open room once they are past its retention time.

use diddy_core::ItemKind;
use diddy_core::retention::now_ms;
use gpui::Context;

use super::TimelineView;
use crate::retention_model::look;

impl TimelineView {
    /// Reads the clock: messages past the room's retention time go, and the
    /// timer is set for the next one.
    pub(super) fn expire(&mut self, cx: &mut Context<Self>) {
        let seen = look(&self.items, &mut self.filter, self.hide_after, now_ms());
        self.expiry_timer = seen.next.map(|wait| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| this.expire(cx)).ok();
            })
        });
        if seen.changed.is_empty() {
            return;
        }
        for ix in seen.changed {
            self.list.remeasure_items(ix..ix + 1);
        }
        self.refresh_runs();
        // Neither the menu nor the editor outlives its message.
        let cutoff = self.filter.expired_before_ms;
        if self
            .menu
            .take_if(|(_, event)| event.expired(cutoff))
            .is_some()
        {
            self.menu_selection = None;
        }
        let edit_gone = self
            .editing
            .as_ref()
            .and_then(|edit| self.index.event_at(&edit.event_id))
            .is_some_and(|ix| {
                matches!(&self.items[ix].kind, ItemKind::Event(event) if event.expired(cutoff))
            });
        if edit_gone {
            self.editing = None;
        }
        cx.notify();
    }
}
