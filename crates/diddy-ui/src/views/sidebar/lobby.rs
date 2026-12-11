//! The room list's ways into a space's lobby, where rooms the user has not
//! joined yet are listed too, and into message search over the space.

use gpui::prelude::*;
use gpui::{Context, FontWeight, SharedString, Window, div, px};

use super::Sidebar;
use crate::components::{h_flex, icon};
use crate::icons::Icon;
use crate::rail::RailSelection;
use crate::search_model::SearchScope;
use crate::state::Page;
use crate::theme::{Theme, font_size, radius};

impl Sidebar {
    /// "Lobby" and "Search" above the rooms of a space: two compact buttons
    /// side by side, set apart from the room rows by a faint fill, the open
    /// one highlighted, as in the previous client (`Space.tsx`, `QuickRow`).
    pub(super) fn space_actions(
        &self,
        selection: &RailSelection,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let RailSelection::Space(space_id) = selection else {
            return None;
        };
        let lobby_page = Page::Lobby(space_id.clone());
        let search_page = Page::MessageSearch(SearchScope::Space(space_id.clone()));
        let page = self.state.read(cx).page.clone();
        let button = |id: &'static str, glyph: Icon, label: &'static str, target: Page| {
            let selected = page.as_ref() == Some(&target);
            quick_button(
                id,
                glyph,
                label,
                selected,
                theme,
                cx.listener(move |this, _, _, cx| {
                    let page = target.clone();
                    this.state.update(cx, |state, cx| state.open_page(page, cx));
                }),
            )
        };
        let lobby = button("space-lobby", Icon::Flag, "Lobby", lobby_page);
        let search = button("space-search", Icon::Search, "Search", search_page);
        // The list's 12 px gap below the row plus the row's own 4 px.
        Some(
            h_flex()
                .flex_none()
                .gap(px(4.))
                .pb(px(16.))
                .child(lobby)
                .child(search),
        )
    }
}

/// One of the two: 32 px high, the label centred after its 18 px icon
/// (filled while its page is open), on a 6 % fill that goes to 10 % under
/// the pointer and to the selection colour while open.
fn quick_button(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    selected: bool,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let hover = theme.foreground.opacity(0.10);
    h_flex()
        .id(SharedString::from(id))
        .flex_1()
        .min_w_0()
        .h(px(32.))
        .px(px(8.))
        .gap(px(8.))
        .justify_center()
        .rounded(radius::ROW)
        .cursor_pointer()
        .text_size(px(font_size::BODY))
        .font_weight(FontWeight::MEDIUM)
        .when(selected, |el| el.bg(theme.list_active))
        .when(!selected, |el| {
            el.bg(theme.foreground.opacity(0.06))
                .hover(move |el| el.bg(hover))
        })
        .child(icon(glyph, px(18.)).filled(selected))
        .child(div().min_w_0().truncate().child(label))
        .on_click(on_click)
}
