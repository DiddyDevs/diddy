//! The sidebar's part of room membership: the left rooms and the menus of
//! rooms, spaces and the list's header.

use std::collections::HashMap;

use diddy_core::{AskFirst, LeftRoomSummary, RoomAddress};
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ClipboardItem, ElementId, Entity, FontWeight, MouseButton, Pixels, Point,
    div, px,
};

use super::Sidebar;
use super::rows::category_header;
use crate::components::{Avatar, Button, ContextMenu, focus, h_flex};
use crate::icons::Icon;
use crate::list_menu::{self, JoinAllState, ListMenu, SpaceEntry};
use crate::rail::{self, RailSelection, Unread};
use crate::rail_tiles;
use crate::settings as prefs;
use crate::space_auto_join::SpaceAutoJoin;
use crate::space_order;
use crate::state::Page;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::room_dialogs::RoomDialogs;
use crate::views::room_menu::{self, RoomMenu};

pub(super) struct SidebarMembership {
    dialogs: Entity<RoomDialogs>,
    menu: Option<(Point<Pixels>, Menu)>,
    /// The menu was open when the button that opened it was pressed: the
    /// click closes it.
    pub(super) menu_was_open: bool,
    /// "Join All Rooms" of each space, while it runs and shows its result.
    join_all: HashMap<String, JoinAllState>,
    /// Whether the user may invite people to the space whose menu is open;
    /// `None` until known.
    can_invite: Option<bool>,
    /// Joins new rooms of the spaces that have "Auto-Join Rooms" on.
    _auto_join: Entity<SpaceAutoJoin>,
    /// The menu's top right corner sits at its position, as below a row's
    /// "⋮" button; otherwise its top left corner does.
    menu_align_end: bool,
    /// The room menu's notification mode switcher is open.
    switcher_open: bool,
}

/// What the open context menu is about.
#[derive(Clone, PartialEq)]
pub(super) enum Menu {
    /// Home's title.
    Home,
    /// A space's title.
    Space(String),
    /// The "+" of Home's header.
    Add,
    /// The "+" of the rail.
    RailAdd,
    /// A right click on the rail's Home tile.
    RailHome,
    /// A right click on a space's tile in the rail.
    RailSpace(String),
    /// The ⋮ of a space's lobby.
    Lobby(String),
    Room {
        room_id: String,
        name: String,
    },
    LeftRoom(LeftRoomSummary),
}

impl Menu {
    pub(super) fn from_list(menu: ListMenu) -> Self {
        match menu {
            ListMenu::Home => Self::Home,
            ListMenu::Space(id) => Self::Space(id),
        }
    }
}

impl SidebarMembership {
    pub(super) fn dialogs(&self) -> Entity<RoomDialogs> {
        self.dialogs.clone()
    }

    pub(super) fn new(dialogs: Entity<RoomDialogs>, auto_join: Entity<SpaceAutoJoin>) -> Self {
        Self {
            dialogs,
            menu: None,
            menu_was_open: false,
            join_all: HashMap::new(),
            can_invite: None,
            _auto_join: auto_join,
            menu_align_end: false,
            switcher_open: false,
        }
    }

    pub(super) fn menu_open(&self, menu: &Menu) -> bool {
        matches!(&self.menu, Some((_, open)) if open == menu)
    }
}

impl Sidebar {
    pub(super) fn open_menu(&mut self, at: Point<Pixels>, menu: Menu, cx: &mut Context<Self>) {
        self.open_menu_at(at, false, menu, cx);
    }

    /// The menu of a room listed elsewhere, such as on the home page.
    pub(in crate::views) fn open_room_menu(
        &mut self,
        at: Point<Pixels>,
        room_id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        self.open_menu(at, Menu::Room { room_id, name }, cx);
    }

    pub(super) fn open_menu_below(
        &mut self,
        button: Bounds<Pixels>,
        menu: Menu,
        cx: &mut Context<Self>,
    ) {
        let at = room_menu::corner_below(button);
        self.open_menu_at(at, true, menu, cx);
    }

    fn open_menu_at(
        &mut self,
        at: Point<Pixels>,
        align_end: bool,
        menu: Menu,
        cx: &mut Context<Self>,
    ) {
        match &menu {
            Menu::Space(space_id) | Menu::RailSpace(space_id) | Menu::Lobby(space_id) => {
                self.load_can_invite(space_id.clone(), cx)
            }
            Menu::Room { room_id, .. } => {
                let room_id = room_id.clone();
                self.room_menu
                    .update(cx, |room_menu, cx| room_menu.refresh(room_id, cx));
            }
            _ => {}
        }
        self.rail_tiles.add_open = menu == Menu::RailAdd;
        self.membership.menu = Some((at, menu));
        self.membership.menu_align_end = align_end;
        self.membership.switcher_open = false;
        cx.notify();
    }

    /// The ways to another space, from the row of spaces of a phone.
    pub(in crate::views) fn open_space_menu(&mut self, cx: &mut Context<Self>) {
        self.open_menu(Point::default(), Menu::RailAdd, cx);
    }

    /// The lobby header's ⋮, whose menu hangs below `button`. The lobby asks
    /// here because the entries are those of the space's menu.
    pub(in crate::views) fn open_lobby_menu(
        &mut self,
        space_id: String,
        button: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.open_menu_below(button, Menu::Lobby(space_id), cx);
    }

    /// The dialogs and room actions the lobby's item menus share with the
    /// room list.
    pub(in crate::views) fn room_actions(&self) -> (Entity<RoomDialogs>, Entity<RoomMenu>) {
        (self.membership.dialogs(), self.room_menu.clone())
    }

    pub(in crate::views) fn lobby_menu_open(&self) -> bool {
        matches!(self.membership.menu, Some((_, Menu::Lobby(_))))
    }

    pub(in crate::views) fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.membership.menu = None;
        self.rail_tiles.add_open = false;
        cx.notify();
    }

    /// The room whose menu is open.
    pub(super) fn room_menu_open(&self) -> Option<&str> {
        match &self.membership.menu {
            Some((_, Menu::Room { room_id, .. })) => Some(room_id),
            _ => None,
        }
    }

    fn load_can_invite(&mut self, space_id: String, cx: &mut Context<Self>) {
        self.membership.can_invite = None;
        let request = self.state.read(cx).core().can_invite(space_id.clone());
        cx.spawn(async move |this, cx| {
            let can = request.await.unwrap_or_else(|err| {
                tracing::warn!("reading who may invite failed: {err:#}");
                false
            });
            this.update(cx, |this, cx| {
                if matches!(
                    &this.membership.menu,
                    Some((_, Menu::Space(id) | Menu::RailSpace(id) | Menu::Lobby(id)))
                        if *id == space_id
                ) {
                    this.membership.can_invite = Some(can);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// "Mark as Read" of Home or a space, from its header or its rail tile.
    fn mark_read(&mut self, selection: &RailSelection, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let rooms = list_menu::rooms_to_mark_read(selection, &state.rooms, &state.spaces);
        if rooms.is_empty() {
            return;
        }
        let request = state.core().mark_rooms_read(rooms);
        crate::spawn_request(cx, async move {
            if let Err(err) = request.await {
                tracing::warn!("marking rooms as read failed: {err:#}");
            }
        })
        .detach();
    }

    fn join_all(&mut self, space_id: String, cx: &mut Context<Self>) {
        if self.membership.join_all.get(&space_id) == Some(&JoinAllState::Joining) {
            return;
        }
        self.membership
            .join_all
            .insert(space_id.clone(), JoinAllState::Joining);
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .join_all_space_rooms(space_id.clone());
        cx.spawn(async move |this, cx| {
            let result = match request.await {
                Ok(done) => JoinAllState::Done(done),
                Err(err) => {
                    tracing::warn!("joining all rooms of {space_id} failed: {err:#}");
                    JoinAllState::Failed
                }
            };
            let shown = result.clone();
            this.update(cx, |this, cx| {
                this.membership.join_all.insert(space_id.clone(), result);
                cx.notify();
            })
            .ok();
            cx.background_executor()
                .timer(list_menu::JOIN_ALL_RESULT_SHOWN)
                .await;
            this.update(cx, |this, cx| {
                // Unless it was started again meanwhile.
                if this.membership.join_all.get(&space_id) == Some(&shown) {
                    this.membership.join_all.remove(&space_id);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn copy_link(&mut self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().room_link(room_id);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(link) => cx.write_to_clipboard(ClipboardItem::new_string(link)),
                Err(err) => this.membership.dialogs.update(cx, |dialogs, cx| {
                    dialogs.show_error(
                        diddy_i18n::t!("Could not copy the link"),
                        format!("{err:#}"),
                        cx,
                    )
                }),
            })
            .ok();
        })
        .detach();
    }

    /// The menu of a space, with `groups` of entries split by hairlines.
    fn render_space_menu(
        &self,
        context: ContextMenu,
        space_id: String,
        groups: Vec<Vec<SpaceEntry>>,
        cx: &mut Context<Self>,
    ) -> ContextMenu {
        let state = self.state.read(cx);
        let name = rail::title(&RailSelection::Space(space_id.clone()), &state.spaces).to_owned();
        let selection = RailSelection::Space(space_id.clone());
        let nothing_unread =
            list_menu::rooms_to_mark_read(&selection, &state.rooms, &state.spaces).is_empty();
        let settings = prefs::current(cx);
        let auto_joins = settings.auto_joins(&space_id);
        let join_all = self
            .membership
            .join_all
            .get(&space_id)
            .cloned()
            .unwrap_or_default();
        let mut context = context;
        for (ix, group) in groups.into_iter().enumerate() {
            if ix > 0 {
                context = context.separator();
            }
            for entry in group {
                let view = cx.weak_entity();
                let id = space_id.clone();
                let label = match entry {
                    SpaceEntry::JoinAll => list_menu::join_all_label(&join_all),
                    _ => entry.label().to_owned(),
                };
                let handler = {
                    let name = name.clone();
                    let dialogs = self.membership.dialogs.clone();
                    let room_menu = self.room_menu.clone();
                    let state = self.state.clone();
                    move |_: &gpui::ClickEvent, window: &mut gpui::Window, cx: &mut gpui::App| {
                        match entry {
                            SpaceEntry::MarkAsRead => {
                                let selection = RailSelection::Space(id.clone());
                                view.update(cx, |this, cx| this.mark_read(&selection, cx))
                                    .ok();
                            }
                            SpaceEntry::JoinAll => {
                                view.update(cx, |this, cx| this.join_all(id.clone(), cx))
                                    .ok();
                            }
                            SpaceEntry::AutoJoin => {
                                let on = prefs::get(cx).auto_joins(&id);
                                prefs::edit(cx, |settings| settings.set_auto_join(&id, !on));
                            }
                            SpaceEntry::Invite => dialogs.update(cx, |dialogs, cx| {
                                dialogs.open_invite(id.clone(), window, cx)
                            }),
                            SpaceEntry::CopyLink => {
                                view.update(cx, |this, cx| this.copy_link(id.clone(), cx))
                                    .ok();
                            }
                            SpaceEntry::Settings => room_menu
                                .update(cx, |menu, cx| menu.open_settings(id.clone(), window, cx)),
                            SpaceEntry::Unpin => {
                                view.update(cx, |this, cx| this.unpin_space(&id, cx)).ok();
                            }
                            SpaceEntry::EventTimeline => state
                                .update(cx, |state, cx| state.open_space_timeline(id.clone(), cx)),
                            SpaceEntry::Leave => dialogs.update(cx, |dialogs, cx| {
                                dialogs.open_leave_space(id.clone(), name.clone(), cx)
                            }),
                        }
                    }
                };
                context = match entry.icon() {
                    Some(glyph) => context.item_with_icon(label, glyph, handler),
                    None => context.item(label, None, false, handler),
                };
                context = match entry {
                    SpaceEntry::MarkAsRead => context.disabled(nothing_unread),
                    SpaceEntry::JoinAll => context.disabled(join_all == JoinAllState::Joining),
                    SpaceEntry::AutoJoin => context.checked(auto_joins),
                    SpaceEntry::Invite => context
                        .accent()
                        .disabled(self.membership.can_invite != Some(true)),
                    SpaceEntry::Leave => context.danger(),
                    _ => context,
                };
                if entry.keeps_menu_open() {
                    context = context.keep_open();
                }
            }
        }
        context
    }

    /// The menu of the rail's Home tile: "Mark as Read".
    fn render_home_menu(&self, context: ContextMenu, cx: &mut Context<Self>) -> ContextMenu {
        let home = RailSelection::Home;
        let state = self.state.read(cx);
        let nothing_unread =
            list_menu::rooms_to_mark_read(&home, &state.rooms, &state.spaces).is_empty();
        let view = cx.weak_entity();
        context
            .item_with_icon(
                SpaceEntry::MarkAsRead.label(),
                Icon::CheckTwice,
                move |_, _, cx| {
                    view.update(cx, |this, cx| this.mark_read(&home, cx)).ok();
                },
            )
            .disabled(nothing_unread)
    }

    /// The menu of Home's title: also the way to the Inbox's pages.
    fn render_title_menu(&self, context: ContextMenu, cx: &mut Context<Self>) -> ContextMenu {
        let pages = [
            (Page::Notifications, Icon::Inbox),
            (Page::Invites, Icon::Mail),
            (Page::Saved, Icon::Bookmark),
        ];
        let context = self.render_home_menu(context, cx).separator();
        pages.into_iter().fold(context, |context, (page, glyph)| {
            let label = rail::inbox_page_title(&page).unwrap_or_default();
            let state = self.state.clone();
            context.item_with_icon(label, glyph, move |_, _, cx| {
                let page = page.clone();
                state.update(cx, |state, cx| state.open_inbox(page, cx));
            })
        })
    }

    /// The menu of Home's "+".
    fn render_add_menu(&self, context: ContextMenu, cx: &mut Context<Self>) -> ContextMenu {
        let view = cx.weak_entity();
        let (create, join) = (self.membership.dialogs(), self.membership.dialogs());
        let state = self.state.clone();
        context
            .item_with_icon(
                diddy_i18n::t!("New Message"),
                Icon::Message,
                move |_, _, cx| {
                    view.update(cx, |this, cx| this.open_create_chat(cx)).ok();
                },
            )
            .item_with_icon(
                diddy_i18n::t!("Create Room"),
                Icon::Hash,
                move |_, window, cx| {
                    create.update(cx, |dialogs, cx| dialogs.open_create(window, cx))
                },
            )
            .separator()
            .item_with_icon(
                diddy_i18n::t!("Join with Address"),
                Icon::Link,
                move |_, window, cx| join.update(cx, |dialogs, cx| dialogs.open_join(window, cx)),
            )
            .item_with_icon(
                diddy_i18n::t!("Explore Community"),
                Icon::Explore,
                move |_, _, cx| {
                    state.update(cx, |state, cx| state.open_page(Page::Explore, cx));
                },
            )
    }

    /// The menu of the rail's "+".
    fn render_rail_add_menu(&self, context: ContextMenu) -> ContextMenu {
        let (create, join) = (self.membership.dialogs(), self.membership.dialogs());
        context
            .item_with_icon(
                diddy_i18n::t!("Create Space"),
                Icon::Space,
                move |_, window, cx| {
                    create.update(cx, |dialogs, cx| dialogs.open_create_space(window, cx))
                },
            )
            .item_with_icon(
                diddy_i18n::t!("Join with Address"),
                Icon::Link,
                move |_, window, cx| join.update(cx, |dialogs, cx| dialogs.open_join(window, cx)),
            )
    }

    fn rejoin(&mut self, room: LeftRoomSummary, cx: &mut Context<Self>) {
        let address = RoomAddress {
            target: room.room_id,
            via: Vec::new(),
        };
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let request = self.state.read(cx).core().join_room_at(address.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(room_id) => this
                    .state
                    .update(cx, |state, cx| state.reveal_asked_room(ticket, room_id, cx)),
                Err(err) => this.membership.dialogs.update(cx, |dialogs, cx| {
                    match err.downcast_ref::<AskFirst>() {
                        Some(ask) => {
                            dialogs.open_ask(address, Some(room.name), ask.asked, window, cx)
                        }
                        None => dialogs.show_error(
                            diddy_i18n::t!("Could not rejoin"),
                            format!("{err:#}"),
                            cx,
                        ),
                    }
                }),
            })
            .ok();
        })
        .detach();
    }

    /// The collapsible list of left rooms at the end of Home.
    pub(super) fn render_left_rooms(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let left = state.left_rooms.clone();
        if left.is_empty() {
            return Vec::new();
        }
        let folded = rail::is_folded(&state.toggled_categories(cx), rail::HOME_LEFT_ROOMS);
        let header = category_header(
            "left-rooms",
            diddy_i18n::t!("Left Rooms ({{count}})", count = left.len()).into(),
            folded,
            Unread::default(),
            None,
            false,
            &theme,
            cx.listener(|this, _, _, cx| this.toggle_category(rail::HOME_LEFT_ROOMS, cx)),
        );
        let header = div()
            .pt(px(12.))
            .flex_none()
            .child(focus::control(header, &theme))
            .into_any_element();
        let mut rows = vec![header];
        if !folded {
            rows.extend(left.iter().map(|room| self.render_left_room(room, cx)));
        }
        rows
    }

    /// A left room, in the shape of a room row: Rejoin on the row, Forget
    /// in its menu (right-click), as it cannot be undone.
    fn render_left_room(&self, room: &LeftRoomSummary, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let for_menu = room.clone();
        let left = room.clone();
        let hover = theme.list_hover;
        h_flex()
            .id(ElementId::Name(format!("left-{}", room.room_id).into()))
            .h(fs(38.))
            .flex_none()
            .pl(px(8.))
            .pr(px(4.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .text_size(fs(font_size::BODY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.foreground.opacity(0.65))
            .hover(move |el| el.bg(hover))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.open_menu(event.position, Menu::LeftRoom(for_menu.clone()), cx)
                }),
            )
            .child(
                Avatar::new(room.name.clone())
                    .image(room.avatar_url.clone())
                    .size(px(24.)),
            )
            .child(div().flex_1().min_w_0().truncate().child(room.name.clone()))
            // A banned user cannot come back; Forget stays in the menu.
            .when(!room.banned, |el| {
                el.child(
                    Button::new(
                        ElementId::Name(format!("rejoin-{}", room.room_id).into()),
                        diddy_i18n::t!("Rejoin"),
                    )
                    .soft()
                    .on_click(cx.listener(move |this, _, _, cx| this.rejoin(left.clone(), cx))),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (position, menu) = self.membership.menu.clone()?;
        let view = cx.weak_entity();
        let dismiss = {
            let view = view.clone();
            move |_: &mut gpui::Window, cx: &mut gpui::App| {
                view.update(cx, |this, cx| this.close_menu(cx)).ok();
            }
        };
        let mut context = ContextMenu::new(position, dismiss.clone());
        if self.membership.menu_align_end {
            context = context.align_end();
        }
        let dialogs = self.membership.dialogs.clone();
        Some(match menu {
            Menu::Home => self.render_title_menu(context, cx),
            Menu::Add => self.render_add_menu(context, cx),
            Menu::RailAdd => self.render_rail_add_menu(context),
            Menu::RailHome => self.render_home_menu(context, cx),
            Menu::Space(space_id) => {
                let groups = list_menu::space_menu(prefs::get(cx).developer_tools);
                self.render_space_menu(context, space_id, groups, cx)
            }
            Menu::Lobby(space_id) => {
                self.render_space_menu(context, space_id, list_menu::lobby_menu(), cx)
            }
            Menu::RailSpace(space_id) => {
                let pinned = space_order::offers_unpin(&space_id, &self.state.read(cx).spaces);
                let groups = rail_tiles::space_tile_menu(pinned);
                self.render_space_menu(context, space_id, groups, cx)
            }
            Menu::Room { room_id, name } => {
                let toggle = {
                    let view = view.clone();
                    move |_: &mut gpui::Window, cx: &mut gpui::App| {
                        view.update(cx, |this, cx| {
                            this.membership.switcher_open = !this.membership.switcher_open;
                            cx.notify();
                        })
                        .ok();
                    }
                };
                room_menu::room_items(
                    &room_menu::RoomEntry::GROUPS,
                    context,
                    &self.room_menu,
                    &dialogs,
                    &room_id,
                    &name,
                    self.membership.switcher_open,
                    toggle,
                    dismiss,
                    cx,
                )
            }
            Menu::LeftRoom(room) => {
                let left = room.clone();
                context
                    .item(
                        diddy_i18n::t!("Rejoin"),
                        None,
                        room.banned,
                        move |_, _, cx| {
                            view.update(cx, |this, cx| this.rejoin(left.clone(), cx))
                                .ok();
                        },
                    )
                    .item(diddy_i18n::t!("Forget…"), None, false, move |_, _, cx| {
                        dialogs.update(cx, |dialogs, cx| {
                            dialogs.open_forget(room.room_id.clone(), room.name.clone(), cx)
                        });
                    })
            }
        })
    }
}
