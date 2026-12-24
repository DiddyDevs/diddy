//! The room list's header: the name of what is listed, which opens its menu,
//! and beside it what one does with the whole list.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, Bounds, Context, FontWeight, MouseButton, Pixels, canvas, div, point, px};

use super::membership::Menu;
use super::{HEADER_HEIGHT, Sidebar};
use crate::components::{IconButton, focus, h_flex, icon};
use crate::icons::Icon;
use crate::list_menu;
use crate::rail::{self, RailSelection};
use crate::search_model::SearchScope;
use crate::state::Page;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

const MENU_GAP: Pixels = px(6.);

/// Text size of the title over a phone's list.
const LARGE_TITLE: f32 = 28.;

impl Sidebar {
    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let selection = state.rail.clone();
        let page = state.page.clone();
        let phone = state.phone;
        let title = if state.phone && selection == RailSelection::Home {
            diddy_i18n::t!("Chats").to_owned()
        } else {
            rail::title(&selection, &state.spaces).to_owned()
        };
        let title = div()
            .min_w_0()
            .truncate()
            .map(|el| {
                if phone {
                    el.text_size(px(LARGE_TITLE))
                        .line_height(px(LARGE_TITLE + 6.))
                        .font_weight(FontWeight::BOLD)
                } else {
                    el.text_size(fs(font_size::CALLOUT))
                        .line_height(fs(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                }
            })
            .child(title);
        let title = match list_menu::list_menu(&selection) {
            Some(menu) => {
                let menu = Menu::from_list(menu);
                let open = self.membership.menu_open(&menu);
                let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
                let recorded = bounds.clone();
                let title = h_flex()
                    .id("list-menu")
                    .relative()
                    .min_w_0()
                    .h(fs(32.))
                    .max_h(px(46.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .gap(px(2.))
                    .rounded(radius::CONTROL)
                    .cursor_pointer()
                    .when(open, |el| el.bg(theme.ghost_active))
                    .hover(|el| el.bg(theme.list_hover))
                    .child(title)
                    .child(icon(Icon::ChevronBottom, px(16.)).color(theme.foreground.opacity(0.6)))
                    .child(
                        canvas(move |bounds, _, _| recorded.set(bounds), |_, _, _, _| {})
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, _| this.membership.menu_was_open = open),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if std::mem::take(&mut this.membership.menu_was_open) {
                            return this.close_menu(cx);
                        }
                        let title = bounds.get();
                        let at = point(title.left(), title.bottom() + MENU_GAP);
                        this.open_menu(at, menu.clone(), cx);
                    }));
                focus::control(title, &theme).into_any_element()
            }
            None => div().pl(px(8.)).min_w_0().child(title).into_any_element(),
        };
        let page_button = |id: &'static str, glyph: Icon, label: &'static str, target: Page| {
            let open = page.as_ref() == Some(&target);
            IconButton::new(id, glyph, label)
                .active(open)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let page = target.clone();
                    this.state.update(cx, |state, cx| state.open_page(page, cx));
                }))
        };
        let search = |scope| {
            page_button(
                "list-search",
                Icon::Search,
                diddy_i18n::t!("Message Search"),
                Page::MessageSearch(scope),
            )
            .into_any_element()
        };
        let buttons = match &selection {
            RailSelection::Home => vec![search(SearchScope::Home), self.render_add_button(cx)],
            RailSelection::Space(id) => vec![
                page_button(
                    "space-lobby",
                    Icon::Flag,
                    diddy_i18n::t!("Lobby"),
                    Page::Lobby(id.clone()),
                )
                .into_any_element(),
                search(SearchScope::Space(id.clone())),
            ],
            RailSelection::Inbox => Vec::new(),
        };
        h_flex()
            .h(px(if phone { 60. } else { HEADER_HEIGHT }))
            .flex_none()
            .px(px(8.))
            .gap(px(if phone { 0. } else { 2. }))
            // A large title stands on the list itself.
            .when(!phone, |el| {
                el.border_b_1().border_color(theme.sidebar_border)
            })
            .children(
                (phone && matches!(selection, RailSelection::Space(_))).then(|| {
                    let state = self.state.clone();
                    IconButton::new("spaces-back", Icon::ChevronLeft, diddy_i18n::t!("Back"))
                        .on_click(move |_, _, cx| {
                            state.update(cx, |state, cx| state.show_spaces(cx))
                        })
                }),
            )
            .child(title)
            .child(div().flex_1())
            .children(buttons)
            .children(phone.then(|| self.render_account_picture(cx)))
            .into_any_element()
    }

    /// Home's "+": everything that starts a new conversation.
    fn render_add_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.membership.menu_open(&Menu::Add);
        let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
        let recorded = bounds.clone();
        div()
            .relative()
            .flex_none()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| this.membership.menu_was_open = open),
            )
            .child(
                IconButton::new("list-add", Icon::Plus, diddy_i18n::t!("New conversation"))
                    .active(open)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if std::mem::take(&mut this.membership.menu_was_open) {
                            return this.close_menu(cx);
                        }
                        this.open_menu_below(bounds.get(), Menu::Add, cx);
                    })),
            )
            .child(
                canvas(move |bounds, _, _| recorded.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .into_any_element()
    }
}
