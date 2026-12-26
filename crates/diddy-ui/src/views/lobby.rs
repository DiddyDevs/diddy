//! The lobby of a space: everything the space lists, joined or not, grouped by
//! sub-space, under a header with the space's name and topic. The grouping is
//! [`SpaceTree`]'s; this view only pages it in and draws it.

mod add_existing;
mod drag;
mod header;
mod menus;
mod rows;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use diddy_core::{AskFirst, SpaceChild};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Entity, ListAlignment, ListState, Pixels, SharedString, Window, div,
    list, px,
};

use super::sidebar::Sidebar;
use crate::components::bounce::{Scrolls, bounce};
use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::lobby_model::{changed_spaces, joined_children};
use crate::rail::RailSelection;
use crate::space_model::{
    LevelRequest, LobbyRow, SpaceTree, changed_rows, fold_key, lobby_rows, row_key, section_open,
};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, font_size, fs};

const CONTENT_WIDTH: Pixels = px(super::page_kit::CONTENT_WIDTH);
/// How far outside the window rows are drawn ahead.
const OVERDRAW: Pixels = px(400.);

#[derive(Clone)]
enum CachedRow {
    Header(rows::Header),
    Room(rows::Item),
    Tail(rows::Foot),
}

pub struct LobbyView {
    state: Entity<AppState>,
    space_id: String,
    tree: SpaceTree,
    list: ListState,
    /// What the list holds, so only the rows that changed are replaced.
    row_keys: Vec<String>,
    /// Flattened rows built once when tree, rooms/spaces or folded sections
    /// change instead of recomputing `tree.sections` per visible row.
    cached_rows: Vec<CachedRow>,
    rows_stale: bool,
    /// IDs of the rooms being joined.
    joining: HashSet<String>,
    /// The last join or change that failed.
    error: Option<SharedString>,
    /// Whether the user may change what a space lists, by space.
    editable: HashMap<String, bool>,
    /// The joined children of each space, to load changed ones again.
    joined_children: HashMap<String, Vec<String>>,
    menu: Option<menus::OpenMenu>,
    /// The "Add Existing" dialog.
    adding: Option<Entity<add_existing::AddExisting>>,
    /// A drop is being written.
    reordering: bool,
    /// The space's topic is shown in full.
    topic_open: bool,
    /// Draws the header's ⋮ menu.
    sidebar: Entity<Sidebar>,
    /// Where the ⋮ was drawn last; its menu hangs below it.
    menu_button: Rc<Cell<Bounds<Pixels>>>,
    /// The menu was open when the ⋮ that opened it was pressed: the click
    /// closes it.
    menu_was_open: bool,
}

impl LobbyView {
    pub fn new(
        space_id: String,
        sidebar: Entity<Sidebar>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        // Join buttons turn into "Open" when the room list changes, and a
        // joined or opened sub-space has rooms to load.
        cx.observe(&state, |this, _, cx| {
            // A move writes several events; look once all of them are in.
            if !this.reordering {
                this.load_changed(cx);
            }
            this.load_open(cx);
            this.check_rights(cx);
            this.rows_stale = true;
            cx.notify();
        })
        .detach();
        let mut folded = crate::settings::get(cx).folded_categories.clone();
        cx.observe(&crate::settings::store(cx), move |this, store, cx| {
            let now = &store.read(cx).settings().folded_categories;
            if folded != *now {
                folded = now.clone();
                this.rows_stale = true;
                this.load_open(cx);
                cx.notify();
            }
        })
        .detach();
        // The ⋮ is pressed while the sidebar shows its menu.
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        let (tree, first) = SpaceTree::new(space_id.clone());
        let children = joined_children(&state.read(cx).spaces);
        let mut this = Self {
            state,
            space_id,
            tree,
            list: ListState::new(0, ListAlignment::Top, OVERDRAW),
            row_keys: Vec::new(),
            cached_rows: Vec::new(),
            rows_stale: true,
            joining: HashSet::new(),
            error: None,
            editable: HashMap::new(),
            joined_children: children,
            menu: None,
            adding: None,
            reordering: false,
            topic_open: false,
            sidebar,
            menu_button: Rc::default(),
            menu_was_open: false,
        };
        this.send(first, cx);
        this.check_rights(cx);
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

    /// Loads the spaces again whose children changed, here or elsewhere.
    fn load_changed(&mut self, cx: &mut Context<Self>) {
        let now = joined_children(&self.state.read(cx).spaces);
        let changed = changed_spaces(&self.joined_children, &now);
        self.joined_children = now;
        for space_id in changed {
            if let Some(request) = self.tree.refresh(&space_id) {
                self.send(request, cx);
            }
        }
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
                    this.rows_stale = true;
                    this.load_open(cx);
                    this.check_rights(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        self.rows_stale = true;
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
        self.error = None;
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .join_room_at(child.address.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.joining.remove(&child.room_id);
                if let Err(err) = result {
                    match err.downcast_ref::<AskFirst>() {
                        Some(ask) => this.ask(child, ask.asked, window, cx),
                        None => this.error = Some(format!("{}: {err:#}", child.name).into()),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Offers to ask the members of a room for an invite.
    fn ask(&self, child: SpaceChild, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (dialogs, _) = self.sidebar.read(cx).room_actions();
        dialogs.update(cx, |dialogs, cx| {
            dialogs.open_ask(child.address, Some(child.name), asked, window, cx)
        });
    }

    /// Goes to a room or sub-space the user is in.
    fn open(&mut self, room_id: String, is_space: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let top_level = state
                .spaces
                .iter()
                .any(|space| space.id == room_id && space.parent_ids.is_empty());
            if is_space && top_level {
                state.open_rail(RailSelection::Space(room_id), cx);
            } else if is_space {
                // Sub-spaces have no tile of their own: show their lobby.
                state.open_page(Page::Lobby(room_id), cx);
            } else {
                state.reveal_room(room_id, cx);
            }
        });
    }

    /// Row 0 is the room above the first section, the rest are the sections'
    /// rows.
    fn render_row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let content = if index == 0 {
            div().h(px(16.)).into_any_element()
        } else {
            let Some(row) = self.cached_rows.get(index - 1).cloned() else {
                return div().into_any_element();
            };
            match row {
                CachedRow::Header(header) => self.render_section_header(header, cx),
                CachedRow::Room(item) => self.render_room(item, cx),
                CachedRow::Tail(tail) => self.render_tail(tail, cx),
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
        if !self.rows_stale {
            return;
        }
        self.rows_stale = false;
        let open = self.open_sections(cx);
        let sections = self.tree.sections(open);
        let rows = lobby_rows(&sections);
        let mut keys = Vec::with_capacity(rows.len() + 1);
        keys.push("top".to_owned());
        let mut cached = Vec::with_capacity(rows.len());
        for row in rows {
            keys.push(row_key(&sections, row));
            cached.push(match row {
                LobbyRow::Header(section) => {
                    CachedRow::Header(rows::Header::of(&sections[section], section == 0))
                }
                LobbyRow::Room { section, room } => {
                    CachedRow::Room(rows::Item::of(&sections[section], room))
                }
                LobbyRow::Tail(section) => CachedRow::Tail(rows::Foot::of(&sections[section])),
            });
        }
        self.cached_rows = cached;
        if let Some((range, count)) = changed_rows(&self.row_keys, &keys) {
            self.list.splice(range, count);
            self.row_keys = keys;
        }
    }
}

impl Render for LobbyView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let theme = cx.theme().clone();
        self.sync_list(cx);
        let below = px(48.) + crate::views::phone::insets().bottom;
        v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_header(cx))
            .children(self.error.clone().map(|error| {
                h_flex()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .items_start()
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.danger)
                    .child(div().flex_1().min_w_0().child(error))
                    .child(
                        div()
                            .id("lobby-error-dismiss")
                            .flex_none()
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|el| el.text_color(theme.foreground))
                            .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Dismiss"), cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.error = None;
                                cx.notify();
                            }))
                            .child(icon(Icon::Cross, px(14.))),
                    )
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .on_drag_move(cx.listener(Self::scroll_while_dragging))
                    .child(bounce(
                        "lobby-ends",
                        Scrolls::list(self.list.clone(), below),
                        list(
                            self.list.clone(),
                            cx.processor(|this, index, _window, cx| this.render_row(index, cx)),
                        )
                        .flex_1()
                        .w_full()
                        .pb(below),
                    )),
            )
            .children(self.reordering.then(|| drag::reordering_pill(&theme)))
            .children(self.render_menu(cx))
            .children(self.adding.clone())
            .children(self.render_topic(cx))
    }
}
