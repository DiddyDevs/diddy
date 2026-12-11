//! The quick switcher over the workspace and the ways into message search.

use gpui::prelude::*;
use gpui::{Entity, Focusable, Window};

use super::Workspace;
use crate::views::quick_search::{QuickSearch, QuickSearchClosed};

impl Workspace {
    /// Opens the quick switcher (Ctrl/⌘+K, the header's search field), or
    /// closes it if it is open, as the shortcut does in the previous client.
    pub fn toggle_quick_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_search.take().is_some() {
            self.composer.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let quick = cx.new(|cx| QuickSearch::new(window, cx));
        cx.subscribe_in(
            &quick,
            window,
            |this, _, _: &QuickSearchClosed, window, cx| {
                this.quick_search = None;
                // A page (if one opened) has its own field to focus.
                if this.state.read(cx).page.is_none() {
                    this.composer.focus_handle(cx).focus(window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.quick_search = Some(quick);
        cx.notify();
    }

    /// The open quick switcher, drawn over everything else.
    pub(super) fn quick_search_view(&self) -> Option<Entity<QuickSearch>> {
        self.quick_search.clone()
    }
}
