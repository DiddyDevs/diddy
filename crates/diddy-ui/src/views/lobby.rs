//! The lobby of a space: a hero with the space's avatar, name and topic, then
//! everything the space lists, joined or not, grouped by sub-space. The
//! grouping is [`SpaceTree`]'s; this view only pages it in and draws it.

mod hero;
mod rows;

use std::collections::HashSet;

use diddy_core::SpaceChild;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Entity, FontWeight, ListAlignment, ListState, Pixels, SharedString, Window,
    div, list, px,
};

use super::sidebar::HEADER_HEIGHT;
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::RailSelection;
use crate::space_model::{
    LevelRequest, LobbyRow, SpaceTree, changed_rows, fold_key, lobby_rows, row_key, section_open,
};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, font_size, radius};

/// The previous client's content column.
const CONTENT_WIDTH: Pixels = px(964.);
/// How far outside the window rows are drawn ahead.
const OVERDRAW: Pixels = px(400.);

pub struct LobbyView {
    state: Entity<AppState>,
    space_id: String,
    tree: SpaceTree,
    list: ListState,
    /// What the list holds, so only the rows that changed are replaced.
    row_keys: Vec<String>,
    /// IDs of the rooms being joined.
    joining: HashSet<String>,
    join_error: Option<SharedString>,
    /// The hero's topic is shown in full.
    topic_open: bool,
}

impl LobbyView {
    pub fn new(space_id: String, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        // Join buttons turn into "Open" when the room list changes, and a
        // joined or opened sub-space has rooms to load.
        cx.observe(&state, |this, _, cx| {
            this.load_open(cx);
            cx.notify();
        })
        .detach();
        let (tree, first) = SpaceTree::new(space_id.clone());
        let mut this = Self {
            state,
            space_id,
            tree,
            list: ListState::new(0, ListAlignment::Top, OVERDRAW),
            row_keys: Vec::new(),
            joining: HashSet::new(),
            join_error: None,
            topic_open: false,
        };
        this.send(first, cx);
        this
    }

    /// The space the lobby belongs to.
    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    /// Which sections show their rooms.
    fn open_sections(&self, cx: &App) -> impl Fn(&str) -> bool + use<> {
        let state = self.state.read(cx);
        let toggled = state.toggled_categories(cx);
        let joined: HashSet<String> = state.spaces.iter().map(|space| space.id.clone()).collect();
        let root = self.space_id.clone();
        move |space_id| section_open(&toggled, &root, space_id, joined.contains(space_id))
    }

    fn load_open(&mut self, cx: &mut Context<Self>) {
        let open = self.open_sections(cx);
        for request in self.tree.load_open(open) {
            self.send(request, cx);
        }
    }

    fn send(&mut self, request: LevelRequest, cx: &mut Context<Self>) {
        let response = self
            .state
            .read(cx)
            .core()
            .load_space_children(request.space_id.clone(), request.restart);
        cx.spawn(async move |this, cx| {
            let result = response.await.map_err(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                if this.tree.apply(&request, result) {
                    this.load_open(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn toggle_section(&mut self, space_id: &str, cx: &mut Context<Self>) {
        let root = self.space_id.clone();
        self.state.update(cx, |state, cx| {
            let joined = state.is_joined(space_id);
            state.toggle_category(&fold_key(&root, space_id, joined), cx);
        });
    }

    fn load_more(&mut self, space_id: &str, cx: &mut Context<Self>) {
        if let Some(request) = self.tree.load_more(space_id) {
            self.send(request, cx);
        }
    }

    fn join(&mut self, child: SpaceChild, cx: &mut Context<Self>) {
        if !self.joining.insert(child.room_id.clone()) {
            return;
        }
        self.join_error = None;
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .join_room_at(child.address.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.joining.remove(&child.room_id);
                if let Err(err) = result {
                    this.join_error = Some(format!("{}: {err:#}", child.name).into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Goes to a room or sub-space the user is in.
    fn open(&mut self, room_id: String, is_space: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let top_level = state
                .spaces
                .iter()
                .any(|space| space.id == room_id && space.parent_ids.is_empty());
            if is_space && top_level {
                state.select_rail(RailSelection::Space(room_id), cx);
            } else if is_space {
                // Sub-spaces have no tile of their own: show their lobby.
                state.open_page(Page::Lobby(room_id), cx);
            } else {
                state.reveal_room(room_id, cx);
            }
        });
    }

    /// Row 0 is the hero, the rest are the sections' rows.
    fn render_row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let content = if index == 0 {
            self.render_hero(cx)
        } else {
            let open = self.open_sections(cx);
            let sections = self.tree.sections(open);
            let rows = lobby_rows(&sections);
            let Some(&row) = rows.get(index - 1) else {
                return div().into_any_element();
            };
            match row {
                LobbyRow::Header(section) => {
                    let header = rows::Header::of(&sections[section], section == 0);
                    self.render_section_header(header, cx)
                }
                LobbyRow::Room { section, room } => {
                    let item = rows::Item::of(&sections[section], room);
                    self.render_room(item, cx)
                }
                LobbyRow::Tail(section) => {
                    let tail = rows::Foot::of(&sections[section]);
                    self.render_tail(tail, cx)
                }
            }
        };
        // Rows share one centred column.
        h_flex()
            .w_full()
            .justify_center()
            .px(px(16.))
            .child(div().w_full().max_w(CONTENT_WIDTH).child(content))
            .into_any_element()
    }

    /// Tells the list which rows changed since it was last drawn.
    fn sync_list(&mut self, cx: &App) {
        let open = self.open_sections(cx);
        let sections = self.tree.sections(open);
        let mut keys = vec!["hero".to_owned()];
        keys.extend(
            lobby_rows(&sections)
                .into_iter()
                .map(|row| row_key(&sections, row)),
        );
        if let Some((range, count)) = changed_rows(&self.row_keys, &keys) {
            self.list.splice(range, count);
            self.row_keys = keys;
        }
    }

    /// The bar above the lobby.
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let space = self
            .state
            .read(cx)
            .spaces
            .iter()
            .find(|space| space.id == self.space_id)
            .cloned();
        let name = space
            .as_ref()
            .map_or_else(|| "Space".to_owned(), |space| space.name.clone());
        let avatar_url = space.and_then(|space| space.avatar_url);
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                Avatar::new(name.clone())
                    .seed(self.space_id.clone())
                    .image(avatar_url)
                    .tinted()
                    .radius(radius::CONTROL)
                    .size(px(28.)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(font_size::CALLOUT))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("lobby-close")
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(radius::CONTROL)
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

impl Render for LobbyView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        self.sync_list(cx);
        v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_header(cx))
            .children(self.join_error.clone().map(|error| {
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .text_size(px(font_size::BODY))
                    .text_color(theme.danger)
                    .child(error)
            }))
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, index, _window, cx| this.render_row(index, cx)),
                )
                .flex_1()
                .w_full()
                .pb(px(48.)),
            )
            .children(self.render_topic(cx))
    }
}
