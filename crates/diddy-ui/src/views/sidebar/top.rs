//! The way back to the start of the room list, for the tab of a phone that is
//! pressed while its list shows.

use gpui::{Context, ListOffset, Window};
use web_time::Instant;

use super::{Sidebar, at_start};
use crate::phone_model::glide::{Glide, SCREEN};

/// A glide starts no further down than so many heights of the view.
const FURTHEST: f32 = 1.5;

impl Sidebar {
    /// Takes the list back to its start.
    pub(crate) fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        if at_start(self.list.logical_scroll_top()) {
            return;
        }
        if cx.reduce_motion() {
            self.to_top = None;
            self.list.scroll_to(ListOffset::default());
        } else {
            let down = -self.list.scroll_px_offset_for_scrollbar().y;
            let from = down.min(self.list.viewport_bounds().size.height * FURTHEST);
            let mut glide = Glide::new(1., SCREEN);
            glide.go(0.);
            self.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: from,
            });
            self.to_top = Some((glide, from));
        }
        cx.notify();
    }

    /// A frame of that glide, which a finger that scrolls the list ends.
    pub(super) fn glide_to_top(&mut self, window: &mut Window) {
        let Some((glide, from)) = &mut self.to_top else {
            return;
        };
        let top = self.list.logical_scroll_top();
        if top.item_ix != 0 || top.offset_in_item != *from * glide.at() {
            self.to_top = None;
            return;
        }
        let moving = glide.frame(Instant::now());
        self.list.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: *from * glide.at(),
        });
        if moving {
            window.request_animation_frame();
        } else {
            self.to_top = None;
        }
    }
}
