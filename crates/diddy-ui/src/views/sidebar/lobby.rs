//! The room list's ways into a space's lobby, where rooms the user has not
//! joined yet are listed too, and into message search over the space.

use gpui::prelude::*;
use gpui::{Context, px};

use super::Sidebar;
use crate::components::v_flex;
use crate::icons::Icon;
use crate::rail::RailSelection;
use crate::search_model::SearchScope;
use crate::state::Page;
use crate::theme::Theme;

impl Sidebar {
    /// "Lobby" and "Search" above the rooms of a space, as in the previous
    /// client.
    pub(super) fn space_actions(
        &self,
        selection: &RailSelection,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let RailSelection::Space(space_id) = selection else {
            return None;
        };
        let (lobby, search) = (space_id.clone(), space_id.clone());
        Some(
            v_flex()
                .flex_none()
                .pb(px(8.))
                .child(self.nav_row(
                    "space-lobby",
                    Icon::Flag,
                    "Lobby",
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        let page = Page::Lobby(lobby.clone());
                        this.state.update(cx, |state, cx| state.open_page(page, cx));
                    }),
                ))
                .child(self.nav_row(
                    "space-search",
                    Icon::Search,
                    "Search",
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        let page = Page::MessageSearch(SearchScope::Space(search.clone()));
                        this.state.update(cx, |state, cx| state.open_page(page, cx));
                    }),
                )),
        )
    }
}
