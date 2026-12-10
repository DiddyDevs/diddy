//! The pages that take the room's place in the workspace: their lifetime.

use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Window};

use super::Workspace;
use crate::state::Page;
use crate::views::explore::ExploreView;

#[derive(Default)]
pub(super) struct Pages {
    /// Kept while hidden, so looking at a room does not lose the search.
    explore: Option<Entity<ExploreView>>,
}

impl Workspace {
    /// Creates the view of the page that was asked for.
    pub(super) fn sync_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if !matches!(state.session, SessionState::LoggedIn { .. }) {
            // The next account starts afresh.
            self.pages = Pages::default();
            return;
        }
        if state.page == Some(Page::Explore) && self.pages.explore.is_none() {
            self.pages.explore = Some(cx.new(|cx| ExploreView::new(window, cx)));
            cx.notify();
        }
    }

    /// What to show instead of the selected room, if anything.
    pub(super) fn page_view(&self, cx: &Context<Self>) -> Option<AnyElement> {
        match self.state.read(cx).page.as_ref()? {
            Page::Explore => self
                .pages
                .explore
                .clone()
                .map(IntoElement::into_any_element),
        }
    }
}
