//! Space rail, room list and the account panel under it.

mod account;
mod header;
mod keyboard;
mod live;
mod membership;
mod phone_rows;
mod rail_folders;
mod resize;
mod reveal;
mod rows;
mod space_rail;
mod top;

pub(crate) use self::account::own_display_name;
pub use self::keyboard::{NextRoom, NextUnreadRoom, PreviousRoom, PreviousUnreadRoom, step_room};
pub use self::live::SidebarEvent;
pub use self::resize::{cached, extra_width};
pub use self::space_rail::{SpaceRail, cached_rail};

use std::collections::HashMap;

use diddy_core::RoomSummary;
use diddy_core::settings::CallDeviceKind;
use gpui::prelude::*;
use gpui::{
    AnyElement, Entity, FocusHandle, ListAlignment, ListOffset, ListState, Pixels, SharedString,
    Window, canvas, div, list, px,
};

use self::membership::SidebarMembership;
use self::resize::Resize;
use super::call_devices::DevicePicker;
use super::room_dialogs::RoomDialogs;
use super::room_menu::RoomMenu;
use super::welcome::HomePage;
use crate::components::bounce::{Scrolls, bounce};
use crate::components::{Button, EmptyState, StatusMenu, Tooltip, h_flex, icon, skeleton, v_flex};
use crate::home_model::HomeState;
use crate::icons::Icon;
use crate::phone_model::glide::Glide;
use crate::rail::{self, ListEntry, RailSelection, Unread};
use crate::room_list_rows::{self, Add, Entry, Header, Hold, OutOfView, Parts, Row, Section};
use crate::room_preview::RowClock;
use crate::space_auto_join::SpaceAutoJoin;
use crate::space_model::changed_rows;
use crate::state::{AppState, Page, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::phone;

pub const RAIL_WIDTH: f32 = super::titlebar::rail_width(super::titlebar::OVERLAY);
pub const HEADER_HEIGHT: f32 = 54.;

pub struct Sidebar {
    state: Entity<AppState>,
    /// Why something started from here failed.
    notice: Option<SharedString>,
    /// The account menu, while it is open.
    status_menu: Option<Entity<StatusMenu>>,
    /// Typed but not yet sent; applied when the menu closes or a state is picked.
    pending_status: Option<String>,
    /// The device menu opened from the account panel.
    device_menu: Option<(CallDeviceKind, Entity<DevicePicker>)>,
    /// The pointer is over a button that opens one of the panel's menus, so a
    /// click there toggles the menu instead of closing it as a click outside.
    over_menu_button: bool,
    /// Invites, left rooms and the room menus.
    membership: SidebarMembership,
    /// Provides the entries of a room's menu.
    room_menu: Entity<RoomMenu>,
    /// The room row under the pointer: it shows its "⋮" button in place of
    /// its badges.
    hovered_room: Option<String>,
    /// An anchor for actions dispatched from here: with nothing focused they
    /// would never reach the handlers on the window's root view.
    focus_handle: FocusHandle,
    /// The room list as a stop for Tab.
    list_focus: FocusHandle,
    /// The row the keyboard went to in the list.
    cursor: Option<usize>,
    /// Explore's "Explore Community" column, shown in place of the room
    /// list while Explore is open.
    explore_nav: Entity<super::explore_nav::ExploreNav>,
    /// What the window shows while no room is open.
    home: Entity<HomePage>,
    /// What is open on the space rail.
    rail_tiles: space_rail::RailTiles,
    /// The list's right edge, while it is dragged.
    resize: Option<Resize>,
    /// The room list, of which only the rows in view are built.
    list: ListState,
    /// The keys of the rows the list was last told about.
    list_keys: Vec<String>,
    /// The rail entry the rows were built for.
    list_selection: Option<RailSelection>,
    /// A phone: the keys and the place of the list of each rail entry, as it
    /// was left.
    left_at: HashMap<RailSelection, (Vec<String>, ListOffset)>,
    /// The list on its way back to the start, and how far down that began.
    to_top: Option<(Glide, Pixels)>,
    /// The rows of the room list as of the last draw.
    list_rows: Vec<Row>,
    /// What stands in the place of the rows, if there are none to show.
    list_empty: bool,
    /// The rooms, what is selected or the settings changed since the rows
    /// were built. Hovering a row, scrolling and moving pictures draw the
    /// sidebar again too, and must not sort and copy every room for it.
    list_stale: bool,
    /// The text size the rows were measured at.
    list_scale: u16,
    /// Today's date for the times of the rows in view.
    clock: RowClock,
    /// The selected room as of the last time the rows were built.
    revealed: Option<String>,
    /// Another room was selected: scroll to it, if it does not show.
    reveal: bool,
    /// What is unread above and below the view, as of the last layout.
    out_of_view: OutOfView,
}

/// How far past the edges of the room list rows are built ahead.
const LIST_OVERDRAW: Pixels = px(300.);

impl Sidebar {
    pub fn new(
        dialogs: Entity<RoomDialogs>,
        room_menu: Entity<RoomMenu>,
        window: &mut Window,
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
        cx.subscribe(&state, |this, _, change: &StateChange, _| {
            this.list_stale |= *change == StateChange::RoomActivity;
        })
        .detach();
        redraw_on(&state, cx, |this: &Self, change, cx| {
            let state = this.state.read(cx);
            match change {
                StateChange::RoomTyping
                | StateChange::CallActivity
                | StateChange::RoomActivity
                // The badge on the user's own picture.
                | StateChange::AccountUnread => true,
                StateChange::Presence(user_id) => state.is_dm_partner(user_id),
                // Also the people in a call, listed under its room.
                StateChange::Profile(user_id) => {
                    state.is_dm_partner(user_id) || state.calls.is_in_a_call(user_id)
                }
                StateChange::Toasts | StateChange::RoomThreads { .. } => false,
            }
        });
        // "Invite" is enabled once the room menu has read the permission.
        cx.observe(&room_menu, |_, _, cx| cx.notify()).detach();
        let list_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        cx.on_focus(&list_focus, window, |_, _, cx| cx.notify())
            .detach();
        cx.on_blur(&list_focus, window, |_, _, cx| cx.notify())
            .detach();
        Self::listen_to_shortcuts(cx);

        let sidebar = cx.weak_entity();
        Self {
            state,
            notice: None,
            status_menu: None,
            pending_status: None,
            device_menu: None,
            over_menu_button: false,
            home: cx.new(|cx| HomePage::new(dialogs.clone(), sidebar, cx)),
            membership: SidebarMembership::new(dialogs, cx.new(SpaceAutoJoin::new)),
            room_menu,
            hovered_room: None,
            focus_handle: cx.focus_handle(),
            list_focus,
            cursor: None,
            explore_nav: cx.new(super::explore_nav::ExploreNav::new),
            rail_tiles: Default::default(),
            resize: None,
            list: ListState::new(0, ListAlignment::Top, LIST_OVERDRAW),
            list_keys: Vec::new(),
            list_selection: None,
            left_at: HashMap::new(),
            to_top: None,
            list_rows: Vec::new(),
            list_empty: false,
            list_stale: true,
            list_scale: 0,
            clock: RowClock::now(false),
            revealed: None,
            reveal: false,
            out_of_view: OutOfView::default(),
        }
    }

    /// What the window shows while no room is open.
    pub fn home(&self) -> Entity<HomePage> {
        self.home.clone()
    }

    /// Works out the rows of the room list, see [`Self::list_stale`].
    fn build_list(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let selected = rail::highlighted_room(state.selected_room.as_deref(), state.page.as_ref())
            .map(str::to_owned);
        let selection = state.rail.clone();
        let rooms = state.rooms.as_slice();
        let spaces = state.spaces.as_slice();
        // Home has no categories on a phone, so none of them can be folded.
        let one_list = state.phone && selection == RailSelection::Home;
        let toggled = if one_list {
            Default::default()
        } else {
            state.toggled_categories(cx)
        };
        let call_room = state.calls.active_room().map(str::to_owned);
        let has_left_rooms = !state.left_rooms.is_empty();

        let kept = rail::Kept {
            selected: selected.as_deref(),
            call: call_room.as_deref(),
        };
        let entries = rail::room_list(&selection, rooms, spaces, &toggled, kept);
        let invites = match selection {
            RailSelection::Home => state.invites.len(),
            _ => 0,
        };
        let in_inbox = selection == RailSelection::Inbox;
        let empty_state = rail::empty_list(&selection, rooms, spaces);
        let in_home = selection == RailSelection::Home && !empty_state;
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
            && !empty_state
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
            add: None,
            unread: Unread::default(),
        };
        let adds = |add: Add, header: Header| Header {
            add: Some(add),
            ..header
        };
        let owned = |rooms: Vec<&RoomSummary>| rooms.into_iter().cloned().collect::<Vec<_>>();
        let parts = Parts {
            inbox: in_inbox,
            invites: if in_home { invites } else { 0 },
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
                adds(
                    Add::Room,
                    header(
                        "home-rooms",
                        diddy_i18n::t!("Rooms"),
                        rail::HOME_ROOMS,
                        rooms_folded,
                        shows_favourites,
                    ),
                )
            }),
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
                    } => Entry::Header(Header {
                        // Rooms are made in the space itself, not below it.
                        add: (space.id == root).then_some(Add::Room),
                        ..header(
                            &format!("space-{category}"),
                            rail::category_title(space, root),
                            category,
                            *collapsed,
                            index > 0,
                        )
                    }),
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
                header: adds(
                    Add::Chat,
                    header(
                        "home-direct",
                        diddy_i18n::t!("Direct Messages"),
                        rail::HOME_DIRECT,
                        direct_folded,
                        shows_rooms || shows_favourites || shows_direct_favourites,
                    ),
                ),
                rooms: owned(direct),
            }),
            space_direct: space_direct.map(|direct| Section {
                header: adds(
                    Add::Chat,
                    header(
                        "space-direct",
                        diddy_i18n::t!("Direct Messages"),
                        &space_direct_category,
                        space_direct_folded,
                        has_entries,
                    ),
                ),
                rooms: owned(direct),
            }),
            left_rooms: selection == RailSelection::Home && has_left_rooms,
            selected: selected.clone(),
        };
        let mut rows = room_list_rows::rows(parts);
        let state = self.state.read(cx);
        if one_list {
            rows = room_list_rows::latest_first(rows);
        } else if state.phone && in_inbox {
            rows = room_list_rows::activity(state.rooms.as_slice(), state.invites.len());
        }
        let phone = self.state.read(cx).phone;
        self.sync_list(rows, &selection, phone);
        self.list_empty = empty_state;
        if self.revealed != selected {
            self.reveal = selected.is_some();
            self.revealed = selected;
        }
    }

    /// Tells the list which rows changed since it was last drawn, and puts
    /// its view where it belongs (see [`room_list_rows::hold`]).
    fn sync_list(&mut self, rows: Vec<Row>, selection: &RailSelection, phone: bool) {
        let keys: Vec<String> = rows.iter().map(Row::key).collect();
        let left = self.list_selection.replace(selection.clone());
        let same_list = left.as_ref() == Some(selection);
        if !same_list {
            // They belonged to another list.
            self.out_of_view = OutOfView::default();
            self.to_top = None;
        }
        self.cursor = self
            .cursor
            .and_then(|ix| room_list_rows::keep_stop(&self.list_rows, &rows, ix));
        let changed = changed_rows(&self.list_keys, &keys);
        let top = self.list.logical_scroll_top();
        let pixels = -self.list.scroll_px_offset_for_scrollbar().y;
        let at_pixels = ListOffset {
            item_ix: 0,
            offset_in_item: pixels,
        };
        let place = if same_list {
            changed.as_ref().map(|_| {
                // On its way to the start: that is by pixels, whatever the rows are.
                if let Some((glide, from)) = &self.to_top {
                    return ListOffset {
                        item_ix: 0,
                        offset_in_item: *from * glide.at(),
                    };
                }
                match room_list_rows::hold(&self.list_keys, &keys, top.item_ix, at_start(top)) {
                    Hold::Start => ListOffset::default(),
                    Hold::Row(item_ix) => ListOffset {
                        item_ix,
                        offset_in_item: top.offset_in_item,
                    },
                    // Without a row to hold on to, keep the pixel offset: the
                    // list clamps it to the new rows' height while laying
                    // them out.
                    Hold::Pixels => at_pixels,
                }
            })
        } else if phone {
            // Each rail entry has its own place, also if its rows are the same.
            if let Some(left) = left {
                self.left_at.insert(left, (self.list_keys.clone(), top));
            }
            let before = self.left_at.get(selection).map(|(then, top)| {
                let held = room_list_rows::hold(then, &keys, top.item_ix, at_start(*top));
                match held {
                    Hold::Row(item_ix) => ListOffset {
                        item_ix,
                        offset_in_item: top.offset_in_item,
                    },
                    Hold::Start | Hold::Pixels => ListOffset::default(),
                }
            });
            Some(before.unwrap_or_default())
        } else {
            // A computer stays as far down in the next list.
            changed.as_ref().map(|_| at_pixels)
        };
        if let Some((range, count)) = changed {
            self.list.splice(range, count);
            self.list_keys = keys;
        }
        if let Some(place) = place {
            self.list.scroll_to(place);
        }
        self.list_rows = rows;
    }

    fn render_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if std::mem::take(&mut self.list_stale) {
            self.build_list(cx);
        }
        self.glide_to_top(window);
        let phone = self.state.read(cx).phone;
        self.clock = RowClock::now(crate::settings::hour24(cx));
        // The rows out of view keep the height they were measured with.
        let scale = crate::theme::text_scale(cx);
        if std::mem::replace(&mut self.list_scale, scale) != scale {
            self.list.remeasure();
        }
        let nothing_new =
            phone && self.list_rows.is_empty() && self.state.read(cx).rail == RailSelection::Inbox;
        let body = match self.list_empty {
            _ if nothing_new => div()
                .id("room-list")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .justify_center()
                .child(
                    EmptyState::new(Icon::Bell, diddy_i18n::t!("You're all caught up")).text(
                        diddy_i18n::t!("Mentions and new messages that notify you show up here."),
                    ),
                ),
            true => {
                // The only way to a first room may be an invite.
                let invites = self.state.read(cx).invites.len();
                let theme = cx.theme().clone();
                v_flex()
                    .id("room-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(8.))
                    .children(
                        (invites > 0).then(|| self.render_invites_row(invites, false, &theme, cx)),
                    )
                    .child(self.render_empty_state(cx))
                    .children(self.render_left_rooms(cx))
            }
            false => {
                // Room to scroll the last row out from under the tab bar.
                let below = if phone {
                    crate::views::phone::tab_bar_room(cx)
                } else {
                    px(8.)
                };
                let rows = list(
                    self.list.clone(),
                    cx.processor(|this, index, window, cx| this.render_list_row(index, window, cx)),
                )
                .size_full()
                .map(|rows| {
                    if phone {
                        rows.pb(below)
                    } else {
                        rows.p(px(8.))
                    }
                });
                // On a computer the rows are padded, on a phone the tab bar covers their end.
                let (padding, covered, chip_bottom) = if phone {
                    (px(0.), below, below + px(8.))
                } else {
                    (px(8.), px(0.), px(8.))
                };
                let sidebar = cx.weak_entity();
                // Drawn after the list, so that its layout is the one of this frame.
                let look = canvas(
                    move |_, window, cx| {
                        // The list is still being drawn.
                        window.defer(cx, move |_, cx| {
                            sidebar
                                .update(cx, |this, cx| this.after_layout(padding, covered, cx))
                                .ok();
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_0();
                let scroller = self
                    .with_keyboard(div().id("room-list"), cx)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(bounce(
                        "room-list-ends",
                        Scrolls::list(self.list.clone(), below),
                        rows,
                    ));
                div()
                    .id("room-list-frame")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(scroller)
                    .child(look)
                    .children(self.render_unread_chips(chip_bottom, cx))
            }
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(self.render_header(window, cx))
            .children(self.render_notice(cx))
            .child(body)
    }

    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.notice.clone()?;
        let theme = cx.theme();
        Some(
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
                .bg(theme.critical_container)
                .text_color(theme.critical_on_container)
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
                .into_any_element(),
        )
    }

    /// Home without rooms. The page next to it offers the ways to get some.
    fn render_empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.home.update(cx, |home, cx| home.shown(cx)) == HomeState::Loading {
            let theme = cx.theme();
            let row = |width| {
                h_flex()
                    .h(fs(50.))
                    .px(px(8.))
                    .gap(px(10.))
                    .child(skeleton(px(36.), px(36.), theme))
                    .child(skeleton(px(width), px(12.), theme))
            };
            return v_flex()
                .children([120., 90., 140., 100.].map(row))
                .into_any_element();
        }
        EmptyState::new(Icon::Message, diddy_i18n::t!("No Rooms"))
            .compact()
            .text(diddy_i18n::t!("You do not have any rooms yet."))
            .action(
                Button::new("empty-new-message", diddy_i18n::t!("New Message"))
                    .soft()
                    .on_click(cx.listener(|this, _, _, cx| this.open_create_chat(cx))),
            )
            .into_any_element()
    }

    /// Folds or opens a room list category for good.
    pub(super) fn toggle_category(&mut self, category: &str, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.toggle_category(category, cx));
    }
}

/// Whether the view is at the start of the list, where it stays.
fn at_start(top: ListOffset) -> bool {
    top.item_ix == 0 && top.offset_in_item <= px(1.)
}

impl Render for Sidebar {
    /// The room list column of the card: header, rooms, account panel.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let on_phone = state.phone;
        // A phone on its side has the spaces beside their rooms: over them they would take the
        // height the rooms need.
        let rail = (on_phone
            && phone::on_its_side(window)
            && matches!(state.rail, RailSelection::Space(_)))
        .then(|| phone::server_rail(true, cx));
        v_flex()
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            // Leftmost child of the card: its fill must follow the card's corner.
            .when(!on_phone, |el| el.rounded_l(radius::CARD_INNER))
            .bg(theme.side_panel)
            .text_color(theme.sidebar_foreground)
            .child(if self.state.read(cx).page == Some(Page::Explore) {
                self.explore_nav.clone().into_any_element()
            } else {
                match rail {
                    Some(rail) => h_flex()
                        .size_full()
                        .items_stretch()
                        .child(rail)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(self.render_list(window, cx)),
                        )
                        .into_any_element(),
                    None => self.render_list(window, cx).into_any_element(),
                }
            })
            // A phone has the "You" tab for it, and a bar of its own for a call.
            .when(!on_phone, |el| el.child(self.render_account_panel(cx)))
            .children(self.render_menu(cx))
    }
}
