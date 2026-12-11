//! The bar above the lobby, like the previous client's `NativeLobbyHeader`:
//! the space's name once the hero is scrolled away, and the "Members" and
//! "More Options" buttons.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, MouseButton, Stateful, canvas, div, px};

use super::LobbyView;
use crate::components::{Avatar, Tooltip, h_flex, icon};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};
use crate::views::sidebar::HEADER_HEIGHT;

/// A soft 36 px button of the header, filled while what it opens is open.
fn soft_button(
    id: &'static str,
    glyph: Icon,
    tip: &'static str,
    active: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let (hover, pressed) = (theme.foreground.opacity(0.10), theme.list_active);
    div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .size(px(36.))
        .items_center()
        .justify_center()
        .rounded(radius::ROW)
        .cursor_pointer()
        .when(active, |el| el.bg(pressed))
        .when(!active, |el| {
            el.bg(theme.foreground.opacity(0.06))
                .hover(move |el| el.bg(hover))
        })
        .tooltip(move |_, cx| Tooltip::text(tip, cx))
        .child(icon(glyph, px(20.)).filled(active))
}

impl LobbyView {
    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let members_open = state.show_members;
        let space = state
            .spaces
            .iter()
            .find(|space| space.id == self.space_id)
            .cloned();
        let name = space
            .as_ref()
            .map_or_else(|| "Space".to_owned(), |space| space.name.clone());
        let avatar_url = space.and_then(|space| space.avatar_url);
        // The hero is the list's first row; past it the header says where
        // one is.
        let past_hero = self.list.logical_scroll_top().item_ix > 0;
        let menu_open = self.sidebar.read(cx).lobby_menu_open();
        let bounds = self.menu_button.clone();
        let recorded = bounds.clone();
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(if past_hero {
                theme.border
            } else {
                gpui::transparent_black()
            })
            .when(past_hero, |el| {
                el.child(
                    Avatar::new(name.clone())
                        .seed(self.space_id.clone())
                        .image(avatar_url)
                        .tinted()
                        .radius(radius::ROW)
                        .size(px(36.)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(font_size::CALLOUT))
                        .line_height(px(20.))
                        .font_weight(FontWeight::BOLD)
                        .child(name),
                )
            })
            .child(div().flex_1())
            .child(
                soft_button("lobby-members", Icon::User, "Members", members_open, &theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |state, cx| {
                            state.set_show_members(!state.show_members, cx)
                        });
                    }),
                ),
            )
            .child(
                soft_button(
                    "lobby-menu",
                    Icon::VerticalDots,
                    "More Options",
                    menu_open,
                    &theme,
                )
                .child(
                    canvas(move |area, _, _| recorded.set(area), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                // A press outside closes the open menu before the button
                // hears of it, so the button remembers whether it was open.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, _| this.menu_was_open = menu_open),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let close = std::mem::take(&mut this.menu_was_open);
                    let space_id = this.space_id.clone();
                    let button = bounds.get();
                    this.sidebar.update(cx, |sidebar, cx| {
                        if close {
                            sidebar.close_menu(cx);
                        } else {
                            sidebar.open_lobby_menu(space_id, button, cx);
                        }
                    });
                })),
            )
            .child(
                div()
                    .id("lobby-close")
                    .size(px(36.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(radius::ROW)
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.list_hover))
                    .child(icon(Icon::Cross, px(20.)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |state, cx| state.close_page(cx))
                    })),
            )
            .into_any_element()
    }
}
