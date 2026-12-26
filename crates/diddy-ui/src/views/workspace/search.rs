//! The quick switcher over the workspace and the ways into message search.

use gpui::prelude::*;
use gpui::{Entity, Focusable, Window};

use super::Workspace;
use crate::components::{cover_tooltips, focus};
use crate::search_model::scope_on_screen;
use crate::state::Page;
use crate::views::quick_search::{self, QuickSearch, QuickSearchClosed};

impl Workspace {
    pub fn toggle_quick_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_search.take().is_some() {
            focus::offer(&self.composer.focus_handle(cx), window, cx);
            cx.notify();
            return;
        }
        cover_tooltips(window);
        let quick = cx.new(|cx| QuickSearch::new(window, cx));
        cx.subscribe_in(
            &quick,
            window,
            |this, _, closed: &QuickSearchClosed, window, cx| {
                this.quick_search = None;
                // A page (if one opened) has its own field to focus.
                if this.state.read(cx).page.is_none() {
                    focus::offer(&this.composer.focus_handle(cx), window, cx);
                }
                if let Some(action) = &closed.0 {
                    quick_search::run(action, &this.membership.dialogs, window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.quick_search = Some(quick);
        cx.notify();
    }

    /// Opens the message search for the room or the list on screen, with the
    /// keyboard in its field. An open one only gets the keyboard back.
    pub fn find_messages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let page = match &state.page {
            Some(page @ Page::MessageSearch(_)) => page.clone(),
            page => {
                let room = state.selected_room.as_deref().filter(|_| page.is_none());
                Page::MessageSearch(scope_on_screen(room, &state.rail))
            }
        };
        self.state.update(cx, |state, cx| state.open_page(page, cx));
        self.sync_pages(window, cx);
        self.focus_message_search(window, cx);
    }

    /// The open quick switcher, drawn over everything else.
    pub(super) fn quick_search_view(&self) -> Option<Entity<QuickSearch>> {
        self.quick_search.clone()
    }
}
