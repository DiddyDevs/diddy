//! Space rail, room list and the account footer.

mod live;
mod lobby;
mod membership;
mod rail_folders;
mod space_rail;

pub use self::live::SidebarEvent;

use std::cell::Cell;
use std::rc::Rc;

use diddy_core::settings::CallDeviceKind;
use diddy_core::{Presence, RoomSummary, SessionState};
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Bounds, Div, ElementId, Entity, FocusHandle, FontWeight, ListAlignment,
    ListOffset, ListState, MouseButton, Pixels, ScrollEvent, SharedString, StyleRefinement, Window,
    anchored, canvas, deferred, div, list, point, px,
};

use self::membership::{Menu, SidebarMembership};
use super::call_devices::DevicePicker;
use super::connections::OpenConnections;
use super::room_dialogs::RoomDialogs;
use super::room_menu::RoomMenu;
use super::settings::OpenSettings;
use crate::components::{
    self, Account, Avatar, Button, StatusMenu, StatusMenuEvent, Tooltip, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::list_menu;
use crate::options_rooms_upkeep::OptionsRoomsUpkeep;
use crate::rail::{self, ListEntry, RailSelection, Unread};
use crate::room_list_rows::{self, Entry, Header, Parts, Row, Section};
use crate::search_model::SearchScope;
use crate::space_auto_join::SpaceAutoJoin;
use crate::space_model::changed_rows;
use crate::state::{AppState, Page, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

pub const RAIL_WIDTH: f32 = 66.;
const LIST_WIDTH: f32 = 272.;
pub const HEADER_HEIGHT: f32 = 54.;

pub struct Sidebar {
    state: Entity<AppState>,
    /// Message of the last planned feature that is not implemented yet.
    notice: Option<SharedString>,
    /// Open while the user picks a presence; `None` when closed.
    status_menu: Option<Entity<StatusMenu>>,
    /// Typed but not yet sent; applied when the menu closes or a state is picked.
    pending_status: Option<String>,
    /// The device menu opened by a chevron of the user panel.
    device_menu: Option<(CallDeviceKind, Entity<DevicePicker>)>,
    /// The pointer is over the user panel: its device chevrons show.
    panel_hovered: bool,
    /// The pointer is over a button that opens one of the panel's menus, so a
    /// click there toggles the menu instead of closing it as a click outside.
    over_menu_button: bool,
    /// Invites, left rooms and the room menus.
    membership: SidebarMembership,
    /// Joins and creates options rooms in the background.
    _options_rooms: Entity<OptionsRoomsUpkeep>,
    /// Provides the entries of a room's menu.
    room_menu: Entity<RoomMenu>,
    /// The room row under the pointer: it shows its "⋮" button in place of
    /// its badges.
    hovered_room: Option<String>,
    /// An anchor for actions dispatched from here: with nothing focused they
    /// would never reach the handlers on the window's root view.
    focus_handle: FocusHandle,
    /// Explore's "Explore Community" column, shown in place of the room
    /// list while Explore is open.
    explore_nav: Entity<super::explore_nav::ExploreNav>,
    /// What is open on the space rail.
    rail_tiles: space_rail::RailTiles,
    /// The room list, of which only the rows in view are built.
    list: ListState,
    /// The keys of the rows the list was last told about.
    list_keys: Vec<String>,
    /// The rail entry the rows were built for.
    list_selection: Option<RailSelection>,
    /// The rows of the room list as of the last draw.
    list_rows: Vec<Row>,
    /// What stands in the place of the rows, if there are none to show.
    list_empty: Option<rail::EmptyList>,
    /// The rooms, what is selected or the settings changed since the rows
    /// were built. Hovering a row, scrolling and moving pictures draw the
    /// sidebar again too, and must not sort and copy every room for it.
    list_stale: bool,
}

/// How long the pointer has to rest on a room before it is prepared: longer
/// than it takes to pass a row, shorter than it takes to click it.
const PREPARE_AFTER_HOVER: std::time::Duration = std::time::Duration::from_millis(60);

/// How far past the edges of the room list rows are built ahead.
const LIST_OVERDRAW: Pixels = px(300.);

impl Sidebar {
    pub fn new(
        dialogs: Entity<RoomDialogs>,
        room_menu: Entity<RoomMenu>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this: &mut Self, _, cx| {
            this.list_stale = true;
            cx.notify();
        })
        .detach();
        // Folded categories, their labels' language, …
        cx.observe(&crate::settings::store(cx), |this, _, cx| {
            this.list_stale = true;
            cx.notify();
        })
        .detach();
        redraw_on(&state, cx, |this: &Self, change, cx| {
            let state = this.state.read(cx);
            match change {
                StateChange::RoomTyping => true,
                StateChange::Presence(user_id) => state.is_dm_partner(user_id),
                // Also the people in a call, listed under its room.
                StateChange::Profile(user_id) => {
                    state.is_dm_partner(user_id) || state.calls.is_in_a_call(user_id)
                }
                StateChange::Toasts => false,
            }
        });
        // "Invite" is enabled once the room menu has read the permission.
        cx.observe(&room_menu, |_, _, cx| cx.notify()).detach();

        Self {
            state,
            notice: None,
            status_menu: None,
            pending_status: None,
            device_menu: None,
            panel_hovered: false,
            over_menu_button: false,
            membership: SidebarMembership::new(dialogs, cx.new(SpaceAutoJoin::new)),
            _options_rooms: cx.new(OptionsRoomsUpkeep::new),
            room_menu,
            hovered_room: None,
            focus_handle: cx.focus_handle(),
            explore_nav: cx.new(super::explore_nav::ExploreNav::new),
            rail_tiles: Default::default(),
            list: ListState::new(0, ListAlignment::Top, LIST_OVERDRAW),
            list_keys: Vec::new(),
            list_selection: None,
            list_rows: Vec::new(),
            list_empty: None,
            list_stale: true,
        }
    }

    fn toggle_status_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.status_menu.take().is_some() {
            self.apply_status(None, cx);
            cx.notify();
            return;
        }
        let state = self.state.read(cx);
        let own = state.own_presence.clone();
        let user_id = match &state.session {
            SessionState::LoggedIn { user_id, .. } => user_id.clone(),
            _ => String::new(),
        };
        let account = Account {
            name: own_display_name(state, &user_id),
            avatar: state.own_avatar_url.clone(),
            user_id,
        };
        self.pending_status = None;
        self.device_menu = None;
        let menu = cx.new(|cx| {
            StatusMenu::new(
                window,
                cx,
                account,
                own.presence,
                own.status_message.as_deref(),
            )
        });
        cx.subscribe_in(
            &menu,
            window,
            |this, _, event: &StatusMenuEvent, window, cx| match event {
                StatusMenuEvent::PresenceSelected(presence) => {
                    this.apply_status(Some(*presence), cx);
                    this.status_menu = None;
                    cx.notify();
                }
                // Sending on every keystroke would spam the server.
                StatusMenuEvent::StatusMessageChanged(text) => {
                    this.pending_status = Some(text.clone())
                }
                StatusMenuEvent::ClearStatus => {
                    this.pending_status = Some(String::new());
                    this.apply_status(None, cx);
                }
                StatusMenuEvent::OpenSettings => {
                    this.status_menu = None;
                    window.dispatch_action(OpenSettings.boxed_clone(), cx);
                    cx.notify();
                }
                StatusMenuEvent::OpenConnections => {
                    this.status_menu = None;
                    window.dispatch_action(OpenConnections.boxed_clone(), cx);
                    cx.notify();
                }
                StatusMenuEvent::SwitchAccount(id) => {
                    this.close_status_menu(cx);
                    this.switch_account(id.clone(), cx);
                }
                StatusMenuEvent::Close => this.close_status_menu(cx),
            },
        )
        .detach();
        self.status_menu = Some(menu);
        cx.notify();
    }

    /// Closes the account menu, sending a status message typed in it.
    fn close_status_menu(&mut self, cx: &mut Context<Self>) {
        if self.status_menu.take().is_some() {
            self.apply_status(None, cx);
            cx.notify();
        }
    }

    /// Opens account `id` in place of the current one, as the connections
    /// dialog does.
    fn switch_account(&mut self, id: String, cx: &mut Context<Self>) {
        let switch = self
            .state
            .update(cx, |state, cx| state.open_account(id, cx));
        cx.spawn(async move |this, cx| {
            let result = switch.await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.notice = Some(format!("{err:#}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the device menu of `kind` above its chevron, or closes it.
    fn toggle_device_menu(&mut self, kind: CallDeviceKind, cx: &mut Context<Self>) {
        let open = self.device_menu.as_ref().map(|(open, _)| *open);
        self.device_menu = None;
        if open != Some(kind) {
            self.close_status_menu(cx);
            self.device_menu = Some((kind, cx.new(|cx| DevicePicker::for_menu(kind, cx))));
        }
        cx.notify();
    }

    /// Sends the chosen presence (or the current one) with the typed status.
    fn apply_status(&mut self, presence: Option<Presence>, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let own = &state.own_presence;
        let message = self.pending_status.take();
        if presence.is_none() && message.is_none() {
            return;
        }
        let presence = presence.unwrap_or(own.presence);
        let message = message.or_else(|| own.status_message.clone());
        let request = state.core().set_presence(presence, message);
        cx.background_spawn(async move {
            if let Err(err) = request.await {
                tracing::warn!("setting the presence failed: {err:#}");
            }
        })
        .detach();
    }

    /// "New Message" and "Create Chat": the page where a direct chat starts.
    fn open_create_chat(&mut self, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.open_page(Page::CreateChat, cx));
    }

    /// One row of the Home / Add menu: icon, label, 36 px high.
    fn nav_row<F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>(
        &self,
        id: &'static str,
        glyph: Icon,
        label: &'static str,
        selected: bool,
        theme: &Theme,
        on_click: F,
    ) -> impl IntoElement + use<F> {
        let hover = theme.list_hover;
        h_flex()
            .id(id)
            .when(selected, |el| el.bg(theme.list_active))
            .h(px(36.))
            .w_full()
            .flex_none()
            .pl(px(8.))
            .pr(px(12.))
            .gap(px(8.))
            .rounded(radius::ROW)
            .cursor_pointer()
            .hover(move |el| el.bg(hover))
            .child(
                div()
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(glyph, px(16.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(font_size::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            )
            .on_click(on_click)
    }

    pub(super) fn category_header(
        &self,
        id: SharedString,
        label: SharedString,
        folded: bool,
        indent: f32,
        theme: &Theme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> Div {
        let group = SharedString::from(format!("category-{id}"));
        let hover = theme.list_hover;
        let chevron = theme.foreground;
        h_flex()
            .h(px(32.))
            .w_full()
            .flex_none()
            .pl(px(4. + indent))
            .pr(px(4.))
            .child(
                h_flex()
                    .id(ElementId::Name(id))
                    .group(group.clone())
                    .flex_1()
                    .min_w_0()
                    .h(px(26.))
                    .px(px(8.))
                    .gap(px(4.))
                    .rounded(radius::CONTROL)
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .child(
                        // folds `config.opacity.P300` and `P500`.
                        div()
                            .flex_none()
                            .text_color(chevron.opacity(0.75))
                            .group_hover(group, move |el| el.text_color(chevron))
                            .child(icon(
                                if folded {
                                    Icon::ChevronRight
                                } else {
                                    Icon::ChevronBottom
                                },
                                px(16.),
                            )),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CAPTION))
                            .line_height(fs(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            // folds `Text priority="300"`.
                            .text_color(theme.foreground.opacity(0.75))
                            .child(label),
                    )
                    .on_click(on_click),
            )
    }

    /// Works out the rows of the room list, see [`Self::list_stale`].
    fn build_list(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let selected = rail::highlighted_room(state.selected_room.as_deref(), state.page.as_ref())
            .map(str::to_owned);
        let selection = state.rail.clone();
        let rooms = state.rooms.as_slice();
        let spaces = state.spaces.as_slice();
        let toggled = state.toggled_categories(cx);
        let call_room = state.calls.active_room().map(str::to_owned);
        let has_left_rooms = !state.left_rooms.is_empty();

        let kept = rail::Kept {
            selected: selected.as_deref(),
            call: call_room.as_deref(),
        };
        let entries = rail::room_list(&selection, rooms, spaces, &toggled, kept);
        let in_inbox = selection == RailSelection::Inbox;
        let empty_state = rail::empty_list(&selection, rooms, spaces);
        let in_home = selection == RailSelection::Home && empty_state.is_none();
        let rooms_folded = rail::is_folded(&toggled, rail::HOME_ROOMS);
        let favourites_folded = rail::is_folded(&toggled, rail::HOME_FAVOURITES);
        let shows_favourites = in_home && rail::shows_home_favourites(rooms);
        let favourites = if shows_favourites {
            rail::home_favourites(rooms, favourites_folded, kept)
        } else {
            Vec::new()
        };
        let shows_rooms = in_home && rail::shows_home_rooms(rooms, spaces);
        let direct_folded = rail::is_folded(&toggled, rail::HOME_DIRECT);
        // "Direct Messages in Spaces": the direct chats below a space's rooms.
        let space_direct_category = match &selection {
            RailSelection::Space(id) => rail::space_direct_category(id),
            _ => String::new(),
        };
        let space_direct_folded = rail::is_folded(&toggled, &space_direct_category);
        let space_direct = rail::space_direct_messages(
            &selection,
            rooms,
            crate::settings::store(cx)
                .read(cx)
                .settings()
                .direct_messages_in_spaces,
            space_direct_folded,
            kept,
        );
        let direct_favourites_folded = rail::is_folded(&toggled, rail::HOME_DIRECT_FAVOURITES);
        let shows_direct_favourites = in_home && rail::shows_home_direct_favourites(rooms);
        let direct_favourites = shows_direct_favourites
            .then(|| rail::home_direct_favourites(rooms, direct_favourites_folded, kept));
        let direct = if in_home && rail::shows_home_direct(rooms) {
            Some(rail::home_direct_messages(rooms, direct_folded, kept))
        } else {
            None
        };
        let empty = entries.is_empty()
            && space_direct.is_none()
            && !in_inbox
            && empty_state.is_none()
            && (!in_home || (shows_rooms && !rooms_folded));
        let root = match &selection {
            RailSelection::Space(id) => id.as_str(),
            _ => "",
        };
        let has_entries = !entries.is_empty();
        let header = |id: &str, label: &str, category: &str, folded: bool, gap: bool| Header {
            id: id.to_owned(),
            label: label.to_owned(),
            category: category.to_owned(),
            folded,
            gap,
        };
        let owned = |rooms: Vec<&RoomSummary>| rooms.into_iter().cloned().collect::<Vec<_>>();
        let parts = Parts {
            inbox: in_inbox,
            home_nav: in_home,
            favourites: shows_favourites.then(|| Section {
                header: header(
                    "home-favourites",
                    diddy_i18n::t!("Favourites"),
                    rail::HOME_FAVOURITES,
                    favourites_folded,
                    false,
                ),
                rooms: owned(favourites),
            }),
            rooms_header: (in_home && shows_rooms).then(|| {
                header(
                    "home-rooms",
                    diddy_i18n::t!("Rooms"),
                    rail::HOME_ROOMS,
                    rooms_folded,
                    false,
                )
            }),
            space_actions: matches!(selection, RailSelection::Space(_)),
            empty,
            entries: entries
                .iter()
                .enumerate()
                .map(|(index, entry)| match entry {
                    ListEntry::Room { room } => Entry::Room((*room).clone()),
                    ListEntry::Header {
                        space,
                        category,
                        collapsed,
                    } => Entry::Header(header(
                        &format!("space-{category}"),
                        rail::category_title(space, root),
                        category,
                        *collapsed,
                        index > 0,
                    )),
                })
                .collect(),
            // Home's favourite direct chats and "Direct Messages" come after
            // "Rooms".
            direct_favourites: direct_favourites.map(|favourites| Section {
                header: header(
                    "home-direct-favourites",
                    diddy_i18n::t!("Favourites"),
                    rail::HOME_DIRECT_FAVOURITES,
                    direct_favourites_folded,
                    shows_rooms || shows_favourites,
                ),
                rooms: owned(favourites),
            }),
            direct: direct.map(|direct| Section {
                header: header(
                    "home-direct",
                    diddy_i18n::t!("Direct Messages"),
                    rail::HOME_DIRECT,
                    direct_folded,
                    shows_rooms || shows_favourites || shows_direct_favourites,
                ),
                rooms: owned(direct),
            }),
            space_direct: space_direct.map(|direct| Section {
                header: header(
                    "space-direct",
                    diddy_i18n::t!("Direct Messages"),
                    &space_direct_category,
                    space_direct_folded,
                    has_entries,
                ),
                rooms: owned(direct),
            }),
            left_rooms: selection == RailSelection::Home && has_left_rooms,
            selected,
        };
        self.sync_list(room_list_rows::rows(parts), &selection);
        self.list_empty = empty_state;
    }

    fn render_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.list_stale) {
            self.build_list(cx);
        }
        let theme = cx.theme().clone();
        let (selection, title) = {
            let state = self.state.read(cx);
            let title = rail::title(&state.rail, &state.spaces).to_owned();
            (state.rail.clone(), title)
        };

        let body = match self.list_empty {
            Some(kind) => {
                let empty_state = self.render_empty_state(kind, &theme, cx);
                let membership_rows = match selection {
                    RailSelection::Home => self.render_left_rooms(cx),
                    _ => Vec::new(),
                };
                v_flex()
                    .id("room-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pt(px(8.))
                    .gap(px(0.))
                    .child(empty_state)
                    .children(membership_rows)
                    .into_any_element()
            }
            None => list(
                self.list.clone(),
                cx.processor(|this, index, window, cx| this.render_list_row(index, window, cx)),
            )
            .flex_1()
            .min_h_0()
            .px(px(8.))
            .pt(px(8.))
            .into_any_element(),
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CALLOUT))
                            .line_height(fs(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    // The faint chevron after a space's name.
                    .when(list_menu::shows_chevron(&selection), |el| {
                        // Folds' gap of 4 px between them, not the header's 8.
                        el.child(
                            div().flex_none().ml(px(-4.)).child(
                                icon(Icon::ChevronBottom, px(16.))
                                    .color(theme.foreground.opacity(0.75)),
                            ),
                        )
                    })
                    .child(div().flex_1())
                    .children(
                        list_menu::list_menu(&selection)
                            .map(|menu| self.render_list_menu_button(Menu::from_list(menu), cx)),
                    ),
            )
            .children(self.notice.clone().map(|notice| {
                h_flex()
                    .id("list-notice")
                    .mx(px(8.))
                    .mt(px(8.))
                    .pl(px(12.))
                    .pr(px(6.))
                    .py(px(6.))
                    .gap(px(6.))
                    .items_start()
                    .rounded(radius::CONTROL)
                    .bg(theme.primary_container)
                    .text_color(theme.primary_on_container)
                    .text_size(fs(font_size::CAPTION))
                    .cursor_pointer()
                    .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Dismiss"), cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notice = None;
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w_0().py(px(2.)).child(notice))
                    .child(
                        div()
                            .flex_none()
                            .mt(px(2.))
                            .child(icon(Icon::Cross, px(14.))),
                    )
            }))
            .child(body)
    }

    /// Tells the list which rows changed since it was last drawn, keeping
    /// the row at the top of the view where it is.
    fn sync_list(&mut self, rows: Vec<Row>, selection: &RailSelection) {
        let keys: Vec<String> = rows.iter().map(Row::key).collect();
        let same_list = self.list_selection.as_ref() == Some(selection);
        self.list_selection = Some(selection.clone());
        if let Some((range, count)) = changed_rows(&self.list_keys, &keys) {
            let top = self.list.logical_scroll_top();
            let pixels = -self.list.scroll_px_offset_for_scrollbar().y;
            let anchor = room_list_rows::anchor(&self.list_keys, &keys, top.item_ix, same_list);
            self.list.splice(range, count);
            // Without a row to hold on to, keep the pixel offset: the list
            // clamps it to the new rows' height while laying them out.
            self.list.scroll_to(match anchor {
                Some(item_ix) => ListOffset {
                    item_ix,
                    offset_in_item: top.offset_in_item,
                },
                None => ListOffset {
                    item_ix: 0,
                    offset_in_item: pixels,
                },
            });
            self.list_keys = keys;
        }
        self.list_rows = rows;
    }

    /// The row at `index`, built only while it is in view.
    fn render_list_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.list_rows.get(index) else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let content = match row {
            Row::Inbox => {
                let state = self.state.read(cx);
                let page = state.page.clone();
                let invites = state.invites.len();
                self.render_inbox_nav(page.as_ref(), invites, &theme, cx)
            }
            Row::HomeNav => self.render_home_nav(&theme, cx),
            Row::SpaceActions => {
                let selection = self.state.read(cx).rail.clone();
                match self.space_actions(&selection, &theme, cx) {
                    Some(actions) => actions.into_any_element(),
                    None => div().into_any_element(),
                }
            }
            Row::Empty => div()
                .p_2()
                .text_size(fs(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::t!("No rooms here."))
                .into_any_element(),
            Row::Header(header) => {
                let category = header.category.clone();
                v_flex()
                    .flex_none()
                    .when(header.gap, |el| el.pt(px(16.)))
                    .child(self.category_header(
                        header.id.clone().into(),
                        header.label.clone().into(),
                        header.folded,
                        0.,
                        &theme,
                        cx.listener(move |this, _, _, cx| this.toggle_category(&category, cx)),
                    ))
                    .into_any_element()
            }
            Row::Room { room, active } => self.render_room_item(room, *active, cx),
            Row::LeftRooms => v_flex()
                .flex_none()
                .children(self.render_left_rooms(cx))
                .into_any_element(),
        };
        // The old scrolled column moved a line per wheel step, faster than
        // the list's own 20 px; rows handle the wheel before the list does.
        let line_height = window.line_height();
        // Rows fill the column as they did stacked in it.
        v_flex()
            .w_full()
            .child(content)
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                this.list.scroll_by(-event.delta.pixel_delta(line_height).y);
                cx.stop_propagation();
                cx.notify();
            }))
            .into_any_element()
    }

    /// Home's Create Room, Join with Address, New Message and Message
    /// Search, and the 12 px below them.
    fn render_home_nav(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let creating_chat = state.page == Some(Page::CreateChat);
        let searching_home = state.page == Some(Page::MessageSearch(SearchScope::Home));
        let dialogs = self.membership.dialogs();
        let join_dialogs = dialogs.clone();
        v_flex()
            .flex_none()
            .gap(px(0.))
            .child(self.nav_row(
                "home-create",
                Icon::Plus,
                diddy_i18n::t!("Create Room"),
                false,
                theme,
                move |_, window, cx| {
                    dialogs.update(cx, |dialogs, cx| dialogs.open_create(window, cx))
                },
            ))
            .child(self.nav_row(
                "home-join",
                Icon::Link,
                diddy_i18n::t!("Join with Address"),
                false,
                theme,
                move |_, window, cx| {
                    join_dialogs.update(cx, |dialogs, cx| dialogs.open_join(window, cx))
                },
            ))
            .child(self.nav_row(
                "home-new-message",
                Icon::Mention,
                diddy_i18n::t!("New Message"),
                creating_chat,
                theme,
                cx.listener(|this, _, _, cx| this.open_create_chat(cx)),
            ))
            .child(self.nav_row(
                "home-search",
                Icon::Search,
                diddy_i18n::t!("Message Search"),
                searching_home,
                theme,
                cx.listener(|this, _, _, cx| {
                    let page = Page::MessageSearch(SearchScope::Home);
                    this.state.update(cx, |state, cx| state.open_page(page, cx));
                }),
            ))
            .child(div().h(px(12.)).flex_none())
            .into_any_element()
    }

    fn render_inbox_nav(
        &self,
        open: Option<&Page>,
        invites: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let hover = theme.list_hover;
        let rows = rail::INBOX_PAGES.iter().map(|page| {
            let selected = open == Some(page);
            let (id, glyph) = match page {
                Page::Invites => ("inbox-invites", Icon::Mail),
                Page::Saved => ("inbox-saved", Icon::Bookmark),
                _ => ("inbox-notifications", Icon::MessageUnread),
            };
            let label = rail::inbox_page_title(page).unwrap_or_default();
            // Pending invites set their row in semibold, with their count.
            let invites = if *page == Page::Invites { invites } else { 0 };
            let badge = rail::invite_badge(invites);
            let target = page.clone();
            h_flex()
                .id(id)
                .h(px(36.))
                .w_full()
                .flex_none()
                .pl(px(8.))
                .pr(px(12.))
                .gap(px(8.))
                .rounded(radius::ROW)
                .cursor_pointer()
                .text_size(fs(font_size::BODY))
                .font_weight(if invites > 0 {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .when(selected, |el| el.bg(theme.list_active))
                .when(!selected, |el| el.hover(move |el| el.bg(hover)))
                .child(
                    div()
                        .size(px(24.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .child(icon(glyph, px(16.)).filled(selected)),
                )
                .child(div().flex_1().min_w_0().truncate().child(label))
                .children((!badge.is_empty()).then(|| room_badge(badge, theme)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let page = target.clone();
                    this.state.update(cx, |state, cx| state.open_page(page, cx));
                }))
                .into_any_element()
        });
        v_flex()
            .flex_none()
            .children(rows.collect::<Vec<_>>())
            .into_any_element()
    }

    fn render_empty_state(
        &self,
        kind: rail::EmptyList,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (glyph, title, line) = match kind {
            rail::EmptyList::Home => (
                Icon::Hash,
                diddy_i18n::t!("No Rooms"),
                diddy_i18n::t!("You do not have any rooms yet."),
            ),
        };
        let buttons = match kind {
            rail::EmptyList::Home => {
                let dialogs = self.membership.dialogs();
                vec![
                    Button::new("empty-create-room", diddy_i18n::t!("Create Room"))
                        .secondary()
                        .on_click(move |_, window, cx| {
                            dialogs.update(cx, |dialogs, cx| dialogs.open_create(window, cx))
                        })
                        .into_any_element(),
                    Button::new("empty-explore", diddy_i18n::t!("Explore Community Rooms"))
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state
                                .update(cx, |state, cx| state.open_page(Page::Explore, cx));
                        }))
                        .into_any_element(),
                ]
            }
        };
        v_flex()
            .flex_1()
            .min_h(px(240.))
            .justify_center()
            .p(px(20.))
            .gap(px(16.))
            .child(
                h_flex()
                    .justify_center()
                    .text_color(theme.foreground)
                    .child(icon(glyph, px(40.))),
            )
            .child(
                v_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(fs(font_size::CALLOUT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_center()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(fs(font_size::BODY))
                            .text_center()
                            .child(line),
                    ),
            )
            .child(v_flex().gap(px(8.)).children(buttons))
    }

    /// Folds or opens a room list category for good.
    pub(super) fn toggle_category(&mut self, category: &str, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.toggle_category(category, cx));
    }

    /// A room's row and, while it has a call, the people in it below.
    fn render_room_item(
        &self,
        room: &RoomSummary,
        active: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let people = self.call_people_in(&room.id, cx);
        let row = self.render_room_row(room, active, people.len(), cx);
        if people.is_empty() {
            return row.into_any_element();
        }
        let theme = cx.theme().clone();
        v_flex()
            .flex_none()
            .child(row)
            .child(self.render_call_people(&room.id, &people, &theme, cx))
            .into_any_element()
    }

    /// Prepares the room the pointer rests on, so that a click shows its
    /// messages at once. Not the rooms it only passes.
    fn prepare_hovered_room(&self, cx: &mut Context<Self>) {
        let Some(room_id) = self.hovered_room.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREPARE_AFTER_HOVER).await;
            let request = this
                .update(cx, |this, cx| {
                    let rests = this.hovered_room.as_ref() == Some(&room_id);
                    rests.then(|| this.state.read(cx).core().prepare_room(room_id))
                })
                .ok()
                .flatten();
            if let Some(request) = request
                && let Err(err) = request.await
            {
                tracing::debug!("preparing a room failed: {err:#}");
            }
        })
        .detach();
    }

    /// `in_call`: how many people are in the room's call, for its badge.
    fn render_room_row(
        &self,
        room: &RoomSummary,
        active: bool,
        in_call: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let room_id = room.id.clone();
        let unread = Unread::of(room);
        let bell = rail::notification_bell(room.notification_level);
        let room_icon = rail::room_icon(room);
        let typing = self.state.read(cx).typing_rooms.contains(&room.id);
        let title = room.title().to_owned();
        let menu = Menu::Room {
            room_id: room.id.clone(),
            name: title.clone(),
        };
        let menu_open = self.room_menu_open() == Some(room.id.as_str());
        let options = menu_open || self.hovered_room.as_deref() == Some(room.id.as_str());
        let hovered_id = room.id.clone();
        let hover = theme.list_hover;
        let weight = if unread.notifications > 0 {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        };
        // The DM partner's profile: their picture and nameplate.
        let partner = room.dm_user_id.as_ref().filter(|_| room.is_direct);
        if let Some(user_id) = partner {
            self.state
                .update(cx, |state, cx| state.ensure_profile(user_id, cx));
        }
        let (picture, plate) = {
            let state = self.state.read(cx);
            let profile = partner.and_then(|user_id| state.profile(user_id));
            let picture =
                rail::dm_row_picture(room, room.partner_avatar(profile)).map(str::to_owned);
            // The nameplate behind the row.
            let plate =
                profile.and_then(|profile| super::profile_decor::nameplate_of(Some(profile), cx));
            (picture, plate)
        };
        let plate = plate.map(|plate| {
            super::profile_decor::nameplate_backdrop(
                &plate,
                theme.sidebar,
                radius::ROW,
                cx.entity_id(),
                cx,
            )
        });
        let leading = if room.is_direct {
            let seed = room.dm_user_id.clone().unwrap_or_else(|| room.id.clone());
            let presence = room
                .dm_user_id
                .as_ref()
                .and_then(|user_id| self.state.read(cx).presences.get(user_id))
                .map(|presence| presence.state);
            let avatar = Avatar::new(title.clone())
                .seed(seed)
                .image(picture)
                .tinted()
                .size(px(24.));
            match presence {
                Some(presence) => avatar.presence(presence),
                None => avatar,
            }
            .into_any_element()
        } else {
            div()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    // 18 px (folds `size="100"`), filled on the open room and
                    // dimmed on rooms without unread messages, like before.
                    icon(room_icon, px(18.)).filled(active).color(
                        theme
                            .foreground
                            .opacity(if unread.notifications > 0 { 1. } else { 0.75 }),
                    ),
                )
                .into_any_element()
        };

        h_flex()
            .id(ElementId::Name(SharedString::from(room.id.clone())))
            .h(px(36.))
            .flex_none()
            .pl(px(8.))
            .pr(px(12.))
            .gap(px(8.))
            .rounded(radius::ROW)
            .cursor_pointer()
            .text_size(fs(font_size::BODY))
            .font_weight(weight)
            .when(active, |el| el.bg(theme.list_active))
            .when(!active, |el| el.hover(move |el| el.bg(hover)))
            // Rooms without unread messages are set in a softer colour.
            .text_color(if unread.notifications > 0 || active {
                theme.foreground
            } else {
                theme.foreground.opacity(0.65)
            })
            .when(plate.is_some(), |el| el.relative().overflow_hidden())
            .children(plate)
            .child(leading)
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when(!options, |el| {
                el.children((unread.notifications > 0).then(|| room_badge(unread, &theme)))
                    .when(rail::shows_typing(typing, active, unread), |el| {
                        el.child(typing_badge(&theme))
                    })
                    .children(bell.map(|bell| icon(bell, px(16.)).color(theme.foreground)))
            })
            // Unlike the badges, it stays while the "⋮" button shows.
            .when(in_call > 0, |el| {
                el.child(live::live_badge(in_call, &theme))
            })
            .when(options, |el| {
                el.pr(px(8.))
                    .child(room_options_button(&room.id, menu_open, menu.clone(), cx))
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let changed = if *hovered {
                    if this.hovered_room.as_ref() == Some(&hovered_id) {
                        false
                    } else {
                        this.hovered_room = Some(hovered_id.clone());
                        this.prepare_hovered_room(cx);
                        true
                    }
                } else if this.hovered_room.as_ref() == Some(&hovered_id) {
                    this.hovered_room = None;
                    true
                } else {
                    false
                };
                if changed {
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state
                    .update(cx, |state, cx| state.select_room(room_id, cx));
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.open_menu(event.position, menu.clone(), cx)
                }),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = match &state.session {
            SessionState::LoggedIn { user_id, .. } => user_id.clone(),
            _ => String::new(),
        };
        let own = state.own_presence.clone();
        let own_avatar = state.own_avatar_url.clone();
        let own_name = own_display_name(state, &user_id);
        let status = components::panel_status(own.presence, own.status_message.as_deref());
        let panel = theme.foreground.opacity(0.05);
        let hover = theme.list_hover;
        let control = |id: &'static str, glyph: Icon, color: gpui::Hsla| {
            div()
                .id(id)
                .size(px(26.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(radius::CONTROL)
                .text_color(color)
                .child(icon(glyph, px(16.)))
        };
        let call_panel = super::call_panel(&self.state, cx);
        let audio = state.calls.shown_audio();
        // Mute and deafen act on the call we are in; outside one they are
        // shown at the disabled opacity and only explain themselves.
        let audio_button =
            |id: &'static str,
             on: Icon,
             off: Icon,
             switched_off: Option<bool>,
             tips: AudioTips,
             press: fn(&Entity<AppState>, &mut gpui::App)| {
                let Some(is_off) = switched_off else {
                    return control(id, on, theme.foreground)
                        .opacity(0.5)
                        .tooltip(move |_, cx| Tooltip::text(diddy_i18n::text(tips.idle), cx));
                };
                let color = if is_off {
                    theme.danger
                } else {
                    theme.foreground
                };
                let state = self.state.clone();
                let tip = if is_off { tips.off } else { tips.on };
                control(id, if is_off { off } else { on }, color)
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .tooltip(move |_, cx| Tooltip::text(diddy_i18n::text(tip), cx))
                    .on_click(move |_, _, cx| press(&state, cx))
            };
        let mic = audio_button(
            "footer-mic",
            Icon::Mic,
            Icon::MicMute,
            audio.map(|audio| audio.muted),
            MIC_TIPS,
            super::call::press_microphone,
        );
        let sound = audio_button(
            "footer-deafen",
            Icon::Headphone,
            Icon::HeadphoneMute,
            audio.map(|audio| audio.deafened),
            SOUND_TIPS,
            super::call::press_sound,
        );
        // The device chevrons only show while the pointer is on the panel, so
        // the name keeps its room.
        let open_device = self.device_menu.as_ref().map(|(kind, _)| *kind);
        let show_chevrons = self.panel_hovered || open_device.is_some();
        let chevron =
            |kind: CallDeviceKind, cx: &mut Context<Self>| {
                show_chevrons.then(|| {
                    let open = open_device == Some(kind);
                    let menu = self
                        .device_menu
                        .as_ref()
                        .filter(|_| open)
                        .map(|(_, picker)| picker.clone());
                    let tip = super::call_devices::menu_title(kind).unwrap_or_default();
                    div()
                        .relative()
                        .flex_none()
                        .ml(px(-4.))
                        .child(
                            div()
                                .id(match kind {
                                    CallDeviceKind::Microphone => "footer-mic-devices",
                                    _ => "footer-sound-devices",
                                })
                                .w(px(16.))
                                .h(px(28.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(radius::CONTROL)
                                .cursor_pointer()
                                .when(open, |el| el.bg(hover))
                                .hover(move |el| el.bg(hover))
                                .tooltip(move |_, cx| Tooltip::text(tip, cx))
                                .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                                    this.over_menu_button = *hovered;
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_device_menu(kind, cx)
                                }))
                                .child(icon(Icon::ChevronBottom, px(16.))),
                        )
                        .children(menu.map(|menu| {
                            above(
                                menu,
                                cx.listener(|this, _, _, cx| {
                                    if !this.over_menu_button {
                                        this.device_menu = None;
                                        cx.notify();
                                    }
                                }),
                            )
                        }))
                })
            };
        let mic_devices = chevron(CallDeviceKind::Microphone, cx);
        let sound_devices = chevron(CallDeviceKind::Speakers, cx);
        let status_menu = self.status_menu.clone().map(|menu| {
            above(
                menu,
                cx.listener(|this, _, _, cx| {
                    if !this.over_menu_button {
                        this.close_status_menu(cx);
                    }
                }),
            )
        });
        let menu_open = self.status_menu.is_some();
        div().flex_none().p(px(8.)).child(
            v_flex()
                .id("user-panel")
                .w_full()
                .rounded(radius::ROW)
                .bg(panel)
                .overflow_hidden()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.panel_hovered = *hovered;
                    cx.notify();
                }))
                .children(call_panel)
                .child(
                    h_flex()
                        .w_full()
                        .h(px(56.))
                        .px(px(8.))
                        .py(px(6.))
                        .gap(px(4.))
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    h_flex()
                                        .id("own-status")
                                        .w_full()
                                        .h(px(44.))
                                        .pl(px(4.))
                                        .pr(px(3.))
                                        .gap(px(8.))
                                        .rounded(radius::CONTROL)
                                        .cursor_pointer()
                                        .when(menu_open, |el| el.bg(hover))
                                        .hover(move |el| el.bg(hover))
                                        .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Account and status"), cx))
                                        .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                                            this.over_menu_button = *hovered;
                                        }))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_status_menu(window, cx)
                                        }))
                                        .child(
                                            Avatar::new(own_name.clone())
                                                .seed(user_id.clone())
                                                .place(crate::avatar_motion_model::AvatarPlace::Account)
                                                .image(own_avatar)
                                                .size(px(36.))
                                                .presence(own.presence)
                                                .presence_ring(theme.sidebar.blend(panel)),
                                        )
                                        .child(
                                            v_flex()
                                                .min_w_0()
                                                .gap(px(1.))
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(fs(font_size::BODY))
                                                        .line_height(fs(18.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(own_name),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(fs(font_size::CAPTION))
                                                        .line_height(fs(16.))
                                                        .text_color(theme.muted_foreground)
                                                        .child(status),
                                                ),
                                        ),
                                )
                                .children(status_menu),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap(px(2.))
                                .child(mic)
                                .children(mic_devices)
                                .child(sound)
                                .children(sound_devices)
                                .child(
                                    control("footer-settings", Icon::Setting, theme.foreground)
                                        .cursor_pointer()
                                        .hover(move |el| el.bg(hover))
                                        .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("User settings"), cx))
                                        .on_click(cx.listener(|_, _, window, cx| {
                                            window.dispatch_action(OpenSettings.boxed_clone(), cx);
                                        })),
                                ),
                        ),
                ),
        )
    }
}

/// Tooltips of the microphone or headphones button of the user panel.
#[derive(Clone, Copy)]
struct AudioTips {
    /// Outside a call.
    idle: &'static str,
    /// In a call, while it is on.
    on: &'static str,
    /// In a call, while it is muted.
    off: &'static str,
}

const MIC_TIPS: AudioTips = AudioTips {
    idle: diddy_i18n::t_mark!("Join a call to use the microphone"),
    on: diddy_i18n::t_mark!("Mute microphone"),
    off: diddy_i18n::t_mark!("Unmute microphone"),
};
const SOUND_TIPS: AudioTips = AudioTips {
    idle: diddy_i18n::t_mark!("Join a call to use the headphones"),
    on: diddy_i18n::t_mark!("Deafen"),
    off: diddy_i18n::t_mark!("Undeafen"),
};

/// `menu` floating 8 px above the top left corner of the element it is put
/// into, over everything else; `on_click_outside` runs on a mouse down
/// outside it.
fn above(
    menu: impl IntoElement,
    on_click_outside: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div().absolute().top_0().left_0().child(
        deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .offset(point(px(0.), px(-8.)))
                .snap_to_window_with_margin(px(8.))
                .child(div().on_mouse_down_out(on_click_outside).child(menu)),
        )
        .with_priority(1),
    )
}

/// The own display name, or the Matrix ID's local part until the profile has
/// loaded.
fn own_display_name(state: &AppState, user_id: &str) -> String {
    state.profile(user_id).map_or_else(
        || state_display_name(user_id),
        |profile| profile.name().to_owned(),
    )
}

/// The part before the colon of a Matrix ID, without the `@`, as the name
/// until the own profile is loaded.
fn state_display_name(user_id: &str) -> String {
    user_id
        .strip_prefix('@')
        .unwrap_or(user_id)
        .split(':')
        .next()
        .unwrap_or(user_id)
        .to_owned()
}

/// The sidebar as a cached view: hovering or typing elsewhere in the window
/// redraws the workspace, but the room list only when it changed itself
/// (#533). It reads the app state and its room menu, and notifies on both.
pub fn cached(sidebar: &Entity<Sidebar>) -> impl IntoElement {
    sidebar.clone().cached(
        StyleRefinement::default()
            .w(px(LIST_WIDTH))
            .h_full()
            .flex_none(),
    )
}

impl Render for Sidebar {
    /// The room list column of the card: header, rooms, user panel.
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .track_focus(&self.focus_handle)
            .relative()
            .w(px(LIST_WIDTH))
            .h_full()
            .flex_none()
            // Leftmost child of the card: its fill must follow the card's corner.
            .rounded_l(radius::CARD_INNER)
            .bg(theme.side_panel)
            .text_color(theme.sidebar_foreground)
            .child(if self.state.read(cx).page == Some(Page::Explore) {
                self.explore_nav.clone().into_any_element()
            } else {
                self.render_list(cx).into_any_element()
            })
            .child(self.render_footer(cx))
            .children(self.render_menu(cx))
    }
}

/// The space rail, a separate view of the same [`Sidebar`] state: it sits
/// outside the card, on the window background.
pub struct SpaceRail {
    sidebar: Entity<Sidebar>,
}

impl SpaceRail {
    pub fn new(sidebar: Entity<Sidebar>, cx: &mut Context<Self>) -> Self {
        // Not whenever the sidebar redraws: that is for every row the pointer
        // crosses and every frame of a moving picture in it.
        cx.observe(&AppState::global(cx), |_, _, cx| cx.notify())
            .detach();
        let mut tiles = sidebar.read(cx).rail_tiles.clone();
        cx.observe(&sidebar, move |_, sidebar, cx| {
            let now = &sidebar.read(cx).rail_tiles;
            if tiles != *now {
                tiles = now.clone();
                cx.notify();
            }
        })
        .detach();
        let mut folded = crate::settings::get(cx).folded_categories.clone();
        cx.observe(&crate::settings::store(cx), move |_, store, cx| {
            let now = &store.read(cx).settings().folded_categories;
            if folded != *now {
                folded = now.clone();
                cx.notify();
            }
        })
        .detach();
        Self { sidebar }
    }
}

/// The rail as a cached view: typing and the cursor blink redraw the
/// workspace but reuse the rail until the room list notifies (#559).
pub fn cached_rail(rail: &Entity<SpaceRail>) -> impl IntoElement {
    rail.clone().cached(
        StyleRefinement::default()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none(),
    )
}

impl Render for SpaceRail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.render_rail(cx))
    }
}

fn typing_badge(theme: &Theme) -> impl IntoElement {
    let dot = || {
        div()
            .size(px(4.))
            .flex_none()
            .rounded_full()
            .bg(theme.foreground)
    };
    h_flex()
        .h(px(12.))
        .px(px(3.))
        .gap(px(1.))
        .flex_none()
        .rounded_full()
        .bg(theme.secondary)
        .border_1()
        .border_color(theme.secondary_line)
        .child(dot())
        .child(dot())
        .child(dot())
}

/// The "⋮" button of a room row: folds' `IconButton` of size 300 (24 px, a
/// 16 px icon, 6 px corners), pressed while the menu it opened is shown. The
/// menu hangs below it.
fn room_options_button(
    room_id: &str,
    menu_open: bool,
    menu: Menu,
    cx: &mut Context<Sidebar>,
) -> impl IntoElement + use<> {
    let theme = cx.theme().clone();
    // Where the button was drawn last, for the menu to hang below it.
    let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
    let recorded = bounds.clone();
    let (hover, pressed) = (theme.list_hover, theme.ghost_active);
    div()
        .id(SharedString::from(format!("room-options-{room_id}")))
        .relative()
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(theme.foreground)
        .when(menu_open, |el| el.bg(pressed))
        .hover(move |el| el.bg(hover))
        .active(move |el| el.bg(pressed))
        .child(icon(Icon::VerticalDots, px(16.)).color(theme.foreground))
        .child(
            canvas(move |area, _, _| recorded.set(Some(area)), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        // A press outside closes the open menu before the button hears of
        // it, so a second press on the button closes its menu, like the
        // header's "⋮".
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, _| this.membership.menu_was_open = menu_open),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if std::mem::take(&mut this.membership.menu_was_open) {
                this.close_menu(cx);
                return;
            }
            if let Some(button) = bounds.get() {
                this.open_menu_below(button, menu.clone(), cx);
            }
        }))
}

fn room_badge(unread: Unread, theme: &Theme) -> impl IntoElement + use<'_> {
    let count = rail::badge_label(unread.notifications);
    components::unread_badge(Some(count.into()), unread.highlights > 0, theme)
}
