//! The room list's way into a space's lobby, where rooms the user has not
//! joined yet are listed too.

use gpui::prelude::*;
use gpui::{Context, px};

use super::Sidebar;
use crate::components::v_flex;
use crate::icons::Icon;
use crate::rail::RailSelection;
use crate::state::Page;
use crate::theme::Theme;

impl Sidebar {
    /// "Lobby" above the rooms of a space, as in the previous client.
    pub(super) fn space_actions(
        &self,
        selection: &RailSelection,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let RailSelection::Space(space_id) = selection else {
            return None;
        };
        let space_id = space_id.clone();
        let open = self.state.read(cx).page == Some(Page::Lobby(space_id.clone()));
        Some(v_flex().flex_none().pb(px(8.)).child(self.nav_row(
            "space-lobby",
            Icon::Flag,
            "Lobby",
            open,
            theme,
            cx.listener(move |this, _, _, cx| {
                let page = Page::Lobby(space_id.clone());
                this.state.update(cx, |state, cx| state.open_page(page, cx));
            }),
        )))
    }
}
