//! The pages that take the room's place in the workspace: their lifetime.

use std::time::Duration;

use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Task, Window};

use super::Workspace;
use crate::explore_model::ExploreTarget;
use crate::state::Page;
use crate::views::create_chat::CreateChatView;
use crate::views::explore::ExploreView;
use crate::views::inbox::{InvitesView, NotificationsView, SavedView};
use crate::views::lobby::LobbyView;
use crate::views::message_search::MessageSearchView;

/// How long a page that is kept while hidden stays: its results and pictures
/// are of no use to somebody who does not come back.
const KEEP_HIDDEN: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(super) struct Pages {
    /// Drops the pages that are kept while hidden, once a room is shown.
    hidden: Option<Task<()>>,
    /// Kept while hidden, so looking at a room does not lose the search.
    explore: Option<Entity<ExploreView>>,
    /// The lobby of the last space opened; another space starts afresh.
    lobby: Option<Entity<LobbyView>>,
    /// Kept while hidden like Explore; opening it for another scope starts
    /// afresh.
    message_search: Option<Entity<MessageSearchView>>,
    /// Kept while hidden, so a half-typed user ID survives a look elsewhere.
    create_chat: Option<Entity<CreateChatView>>,
    /// Kept while hidden, so reading a mention does not lose the place in the list.
    notifications: Option<Entity<NotificationsView>>,
    saved: Option<Entity<SavedView>>,
    invites: Option<Entity<InvitesView>>,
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
            let dialogs = self.membership.dialogs.clone();
            self.pages.explore = Some(cx.new(|cx| ExploreView::new(dialogs, window, cx)));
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
                let sidebar = self.sidebar.clone();
                self.pages.lobby = Some(cx.new(|cx| LobbyView::new(space_id, sidebar, window, cx)));
                cx.notify();
            }
        }
        self.sync_message_search(page.as_ref(), window, cx);
        self.sync_inbox(page.as_ref(), cx);
        if page.is_some() {
            self.timeline
                .update(cx, |_, cx| crate::media_budget::leave_room(cx));
        }
        // Clear `media_budget` visible keys for cached pages that are no longer
        // on screen so their thumbnails do not stay pinned indefinitely.
        if page != Some(Page::Explore)
            && let Some(explore) = &self.pages.explore
        {
            explore.update(cx, |_, cx| crate::media_budget::leave_room(cx));
        }
        if !matches!(page, Some(Page::Lobby(_)))
            && let Some(lobby) = &self.pages.lobby
        {
            lobby.update(cx, |_, cx| crate::media_budget::leave_room(cx));
        }
        if !matches!(page, Some(Page::MessageSearch(_)))
            && let Some(search) = &self.pages.message_search
        {
            search.update(cx, |_, cx| crate::media_budget::leave_room(cx));
        }
        if page != Some(Page::Notifications)
            && let Some(notifications) = &self.pages.notifications
        {
            notifications.update(cx, |_, cx| crate::media_budget::leave_room(cx));
        }
        self.drop_hidden_pages_later(page.is_some(), cx);
    }

    fn drop_hidden_pages_later(&mut self, page_shown: bool, cx: &mut Context<Self>) {
        let pages = &mut self.pages;
        let kept = pages.explore.is_some()
            || pages.lobby.is_some()
            || pages.message_search.is_some()
            || pages.create_chat.is_some()
            || pages.notifications.is_some();
        if page_shown || !kept {
            pages.hidden = None;
        } else if pages.hidden.is_none() {
            pages.hidden = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(KEEP_HIDDEN).await;
                this.update(cx, |this, cx| {
                    if this.pages.lobby.is_some() {
                        this.state.read(cx).core().close_space_listings();
                    }
                    this.pages = Pages::default();
                })
                .ok();
            }));
        }
    }

    /// Creates the Inbox page that is shown. Notifications is kept while hidden, and told
    /// whether it is on screen; the other two are dropped.
    fn sync_inbox(&mut self, page: Option<&Page>, cx: &mut Context<Self>) {
        let pages = &mut self.pages;
        let mut changed = false;
        match page {
            Some(Page::Notifications) if pages.notifications.is_none() => {
                pages.notifications = Some(cx.new(NotificationsView::new));
                changed = true;
            }
            Some(Page::Saved) if pages.saved.is_none() => {
                pages.saved = Some(cx.new(SavedView::new));
                changed = true;
            }
            Some(Page::Invites) if pages.invites.is_none() => {
                pages.invites = Some(cx.new(InvitesView::new));
                changed = true;
            }
            _ => {}
        }
        if let Some(notifications) = &pages.notifications {
            let shown = page == Some(&Page::Notifications);
            notifications.update(cx, |view, cx| view.set_shown(shown, cx));
        }
        if page != Some(&Page::Saved) {
            changed |= pages.saved.take().is_some();
        }
        if page != Some(&Page::Invites) {
            changed |= pages.invites.take().is_some();
        }
        if changed {
            cx.notify();
        }
    }

    /// Message search for `scope`, kept if it is already open for it.
    fn sync_message_search(
        &mut self,
        page: Option<&Page>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Page::MessageSearch(scope)) = page else {
            return;
        };
        let current = self
            .pages
            .message_search
            .as_ref()
            .is_some_and(|search| search.read(cx).scope() == scope);
        if !current {
            let scope = scope.clone();
            self.pages.message_search =
                Some(cx.new(|cx| MessageSearchView::new(scope, self.timeline.clone(), window, cx)));
            cx.notify();
        }
    }

    pub(super) fn focus_message_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &self.pages.message_search {
            search.update(cx, |search, cx| search.focus_term(window, cx));
        }
    }

    /// Opens Explore on the public rooms of `server`.
    pub(super) fn explore_server(&mut self, server: String, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.open_explore(ExploreTarget::Server(server), cx)
        });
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
            Page::Notifications => self
                .pages
                .notifications
                .clone()
                .map(IntoElement::into_any_element),
            Page::Saved => self.pages.saved.clone().map(IntoElement::into_any_element),
            Page::Invites => self
                .pages
                .invites
                .clone()
                .map(IntoElement::into_any_element),
            Page::MessageSearch(_) => self
                .pages
                .message_search
                .clone()
                .map(IntoElement::into_any_element),
        }
    }
}
