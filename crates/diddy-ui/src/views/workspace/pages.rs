//! The pages that take the room's place in the workspace: their lifetime.

use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Window};

use super::Workspace;
use crate::state::Page;
use crate::views::create_chat::CreateChatView;
use crate::views::explore::ExploreView;
use crate::views::lobby::LobbyView;

#[derive(Default)]
pub(super) struct Pages {
    /// Kept while hidden, so looking at a room does not lose the search.
    explore: Option<Entity<ExploreView>>,
    /// The lobby of the last space opened; another space starts afresh.
    lobby: Option<Entity<LobbyView>>,
    /// Kept while hidden, so a half-typed user ID survives a look elsewhere.
    create_chat: Option<Entity<CreateChatView>>,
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
        let page = state.page.clone();
        let core = state.core().clone();
        if page == Some(Page::Explore) && self.pages.explore.is_none() {
            self.pages.explore = Some(cx.new(|cx| ExploreView::new(window, cx)));
            cx.notify();
        }
        if page == Some(Page::CreateChat) && self.pages.create_chat.is_none() {
            self.pages.create_chat = Some(cx.new(|cx| CreateChatView::new(window, cx)));
            cx.notify();
        }
        if let Some(Page::Lobby(space_id)) = &page {
            let current = self
                .pages
                .lobby
                .as_ref()
                .is_some_and(|lobby| lobby.read(cx).space_id() == space_id);
            if !current {
                let space_id = space_id.clone();
                // The listings of the old lobby hold pages nobody shows.
                core.close_space_listings();
                self.pages.lobby = Some(cx.new(|cx| LobbyView::new(space_id, window, cx)));
                cx.notify();
            }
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
            Page::CreateChat => self
                .pages
                .create_chat
                .clone()
                .map(IntoElement::into_any_element),
            Page::Lobby(_) => self.pages.lobby.clone().map(IntoElement::into_any_element),
            page @ (Page::Notifications | Page::Invites | Page::Saved) => {
                crate::views::inbox::placeholder_page(page, cx)
            }
        }
    }
}
