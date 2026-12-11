//! The sidebar's part of room membership: the invite list, the left rooms,
//! the menus to leave rooms, and the ⋮ menus of the list's header.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use diddy_core::{InviteSummary, LeftRoomSummary};
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ClipboardItem, ElementId, Entity, MouseButton, Pixels, Point, canvas, div,
    point, px,
};

use super::Sidebar;
use crate::components::{Avatar, Button, ContextMenu, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::list_menu::{self, JoinAllState, ListMenu, SpaceEntry};
use crate::membership_model::{
    InviteRow, invite_description, invite_rows, inviter, unfolded_invite_rows,
};
use crate::rail::{self, RailSelection};
use crate::settings as prefs;
use crate::space_auto_join::SpaceAutoJoin;
use crate::theme::{ActiveTheme as _, radius};
use crate::views::room_dialogs::RoomDialogs;
use crate::views::room_menu;

pub(super) struct SidebarMembership {
    dialogs: Entity<RoomDialogs>,
    menu: Option<(Point<Pixels>, Menu)>,
    /// Invites being accepted or declined.
    busy_invites: HashSet<String>,
    /// Where the header's ⋮ button was drawn last; its menu hangs below it.
    menu_button: Rc<Cell<Bounds<Pixels>>>,
    /// The menu was open when the ⋮ that opened it was pressed: the click
    /// closes it.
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
#[derive(Clone)]
pub(super) enum Menu {
    /// The ⋮ of Home's or the direct messages' header.
    Home,
    /// The ⋮ of a space's header.
    Space(String),
    Room {
        room_id: String,
        name: String,
    },
    Invite(InviteSummary),
    LeftRoom(LeftRoomSummary),
}

impl Menu {
    pub(super) fn from_list(menu: ListMenu) -> Self {
        match menu {
            ListMenu::MarkAsRead => Self::Home,
            ListMenu::Space(id) => Self::Space(id),
        }
    }
}

/// The previous client's offset between a header button and its menu.
const MENU_OFFSET: Pixels = px(6.);

impl SidebarMembership {
    pub(super) fn dialogs(&self) -> Entity<RoomDialogs> {
        self.dialogs.clone()
    }

    pub(super) fn new(dialogs: Entity<RoomDialogs>, auto_join: Entity<SpaceAutoJoin>) -> Self {
        Self {
            dialogs,
            menu: None,
            busy_invites: HashSet::new(),
            menu_button: Rc::default(),
            menu_was_open: false,
            join_all: HashMap::new(),
            can_invite: None,
            _auto_join: auto_join,
            menu_align_end: false,
            switcher_open: false,
        }
    }
}

impl Sidebar {
    pub(super) fn open_menu(&mut self, at: Point<Pixels>, menu: Menu, cx: &mut Context<Self>) {
        self.open_menu_at(at, false, menu, cx);
    }

    /// Opens a room's menu below its "⋮" button, as the previous client does.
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
            Menu::Space(space_id) => self.load_can_invite(space_id.clone(), cx),
            Menu::Room { room_id, .. } => {
                let room_id = room_id.clone();
                self.room_menu
                    .update(cx, |room_menu, cx| room_menu.refresh(room_id, cx));
            }
            _ => {}
        }
        self.membership.menu = Some((at, menu));
        self.membership.menu_align_end = align_end;
        self.membership.switcher_open = false;
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.membership.menu = None;
        cx.notify();
    }

    /// The room whose menu is open.
    pub(super) fn room_menu_open(&self) -> Option<&str> {
        match &self.membership.menu {
            Some((_, Menu::Room { room_id, .. })) => Some(room_id),
            _ => None,
        }
    }

    /// The ⋮ at the end of the list's header. Its menu ends at the button's
    /// right edge, a little below it, as in the previous client; a second
    /// click closes it.
    pub(super) fn render_list_menu_button(
        &self,
        menu: Menu,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let open = self
            .membership
            .menu
            .as_ref()
            .is_some_and(|(_, open)| matches!(open, Menu::Home | Menu::Space(_)));
        let bounds = self.membership.menu_button.clone();
        let recorded = bounds.clone();
        div()
            .id("list-menu")
            .relative()
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .hover(|el| el.bg(theme.list_hover))
            .when(open, |el| el.bg(theme.ghost_active))
            .child(icon(Icon::VerticalDots, px(20.)))
            .child(
                canvas(move |bounds, _, _| recorded.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            // A press outside closes the open menu before the button hears
            // of it, so the button remembers whether its menu was open.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| this.membership.menu_was_open = open),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if std::mem::take(&mut this.membership.menu_was_open) {
                    this.membership.menu = None;
                    cx.notify();
                    return;
                }
                let button = bounds.get();
                let at = point(button.right(), button.bottom() + MENU_OFFSET);
                this.open_menu(at, menu.clone(), cx)
            }))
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
                if matches!(&this.membership.menu, Some((_, Menu::Space(id))) if *id == space_id) {
                    this.membership.can_invite = Some(can);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn mark_list_read(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let rooms = list_menu::rooms_to_mark_read(&state.rail, &state.rooms, &state.spaces);
        if rooms.is_empty() {
            return;
        }
        let request = state.core().mark_rooms_read(rooms);
        cx.background_spawn(async move {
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
                    dialogs.show_error("Could not copy the link", format!("{err:#}"), cx)
                }),
            })
            .ok();
        })
        .detach();
    }

    fn render_space_menu(
        &self,
        context: ContextMenu,
        space_id: String,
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
        for (ix, group) in list_menu::space_menu(settings.developer_tools)
            .into_iter()
            .enumerate()
        {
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
                                view.update(cx, |this, cx| this.mark_list_read(cx)).ok();
                            }
                            SpaceEntry::JoinAll => {
                                view.update(cx, |this, cx| this.join_all(id.clone(), cx))
                                    .ok();
                            }
                            SpaceEntry::AutoJoin => {
                                let on = prefs::current(cx).auto_joins(&id);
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

    fn accept_invite(&mut self, room_id: String, cx: &mut Context<Self>) {
        if !self.membership.busy_invites.insert(room_id.clone()) {
            return;
        }
        cx.notify();
        let request = self.state.read(cx).core().accept_invite(room_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.membership.busy_invites.remove(&room_id);
                match result {
                    Ok(()) => this
                        .state
                        .update(cx, |state, cx| state.reveal_room(room_id, cx)),
                    Err(err) => this.membership.dialogs.update(cx, |dialogs, cx| {
                        dialogs.show_error("Could not join", format!("{err:#}"), cx)
                    }),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn decline_invite(&mut self, room_id: String, ignore_inviter: bool, cx: &mut Context<Self>) {
        if !self.membership.busy_invites.insert(room_id.clone()) {
            return;
        }
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .decline_invite(room_id.clone(), ignore_inviter);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.membership.busy_invites.remove(&room_id);
                if let Err(err) = result {
                    this.membership.dialogs.update(cx, |dialogs, cx| {
                        dialogs.show_error("Could not decline", format!("{err:#}"), cx)
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn rejoin(&mut self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().join_room(room_id);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(room_id) => this
                    .state
                    .update(cx, |state, cx| state.reveal_room(room_id, cx)),
                Err(err) => this.membership.dialogs.update(cx, |dialogs, cx| {
                    dialogs.show_error("Could not rejoin", format!("{err:#}"), cx)
                }),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_invites(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let invites = state.invites.clone();
        let toggled = state.toggled_categories(cx);
        let folded = |group: &str| rail::is_folded(&toggled, &rail::invite_category(group));
        unfolded_invite_rows(invite_rows(&invites), folded)
            .into_iter()
            .map(|row| match row {
                InviteRow::Header(label) => {
                    let category = rail::invite_category(label);
                    self.category_header(
                        format!("invite-group-{label}").into(),
                        label.into(),
                        folded(label),
                        0.,
                        &theme,
                        cx.listener(move |this, _, _, cx| this.toggle_category(&category, cx)),
                    )
                    .into_any_element()
                }
                InviteRow::Invite(invite) => self.render_invite(invite, cx),
            })
            .collect()
    }

    fn render_invite(&self, invite: &InviteSummary, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let busy = self.membership.busy_invites.contains(&invite.room_id);
        let id = |what: &str| ElementId::Name(format!("{what}-{}", invite.room_id).into());
        let accept_id = invite.room_id.clone();
        let decline_id = invite.room_id.clone();
        let for_menu = invite.clone();
        let for_button = invite.clone();
        h_flex()
            .id(id("invite"))
            .items_start()
            .gap_2()
            .px_2()
            .py_2()
            .rounded_md()
            .hover(|el| el.bg(theme.list_hover))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.open_menu(event.position, Menu::Invite(for_menu.clone()), cx)
                }),
            )
            .child(
                Avatar::new(invite.name.clone())
                    .image(invite.avatar_url.clone())
                    .size(px(32.)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().truncate().child(invite.name.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(invite_description(invite)),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(id("accept"), "Accept")
                                    .primary()
                                    .loading(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.accept_invite(accept_id.clone(), cx)
                                    })),
                            )
                            .child(
                                Button::new(id("decline"), "Decline")
                                    .ghost()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.decline_invite(decline_id.clone(), false, cx)
                                    })),
                            )
                            .child(
                                Button::new(id("invite-more"), "⋯")
                                    .ghost()
                                    .disabled(busy)
                                    .on_click(cx.listener(
                                        move |this, event: &gpui::ClickEvent, _, cx| {
                                            let menu = Menu::Invite(for_button.clone());
                                            this.open_menu(event.position(), menu, cx)
                                        },
                                    )),
                            ),
                    ),
            )
            .into_any_element()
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
        // Set apart from the rooms above, like a category of the previous
        // client (`config.space.S400`).
        let header = div()
            .pt(px(16.))
            .flex_none()
            .child(self.category_header(
                "left-rooms".into(),
                format!("Left rooms ({})", left.len()).into(),
                folded,
                0.,
                &theme,
                cx.listener(|this, _, _, cx| this.toggle_category(rail::HOME_LEFT_ROOMS, cx)),
            ))
            .into_any_element();
        let mut rows = vec![header];
        if !folded {
            rows.extend(left.iter().map(|room| self.render_left_room(room, cx)));
        }
        rows
    }

    fn render_left_room(&self, room: &LeftRoomSummary, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let for_menu = room.clone();
        let room_id = room.room_id.clone();
        let name = room.name.clone();
        h_flex()
            .id(ElementId::Name(format!("left-{}", room.room_id).into()))
            .px_2()
            .py_1()
            .gap_2()
            .rounded_md()
            .hover(|el| el.bg(theme.list_hover))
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
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(room.name.clone()),
            )
            .child(
                Button::new(
                    ElementId::Name(format!("forget-{}", room.room_id).into()),
                    "Forget",
                )
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.membership.dialogs.update(cx, |dialogs, cx| {
                        dialogs.open_forget(room_id.clone(), name.clone(), cx)
                    });
                })),
            )
            .into_any_element()
    }

    pub(super) fn render_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (position, menu) = self.membership.menu.clone()?;
        let view = cx.weak_entity();
        let dismiss = {
            let view = view.clone();
            move |_: &mut gpui::Window, cx: &mut gpui::App| {
                view.update(cx, |this, cx| {
                    this.membership.menu = None;
                    cx.notify();
                })
                .ok();
            }
        };
        let mut context = ContextMenu::new(position, dismiss.clone());
        if self.membership.menu_align_end {
            context = context.align_end();
        }
        let dialogs = self.membership.dialogs.clone();
        Some(match menu {
            Menu::Home => {
                let state = self.state.read(cx);
                let nothing_unread =
                    list_menu::rooms_to_mark_read(&state.rail, &state.rooms, &state.spaces)
                        .is_empty();
                context
                    .item_with_icon(
                        SpaceEntry::MarkAsRead.label(),
                        Icon::CheckTwice,
                        move |_, _, cx| {
                            view.update(cx, |this, cx| this.mark_list_read(cx)).ok();
                        },
                    )
                    .disabled(nothing_unread)
                    .align_end()
            }
            Menu::Space(space_id) => self.render_space_menu(context, space_id, cx).align_end(),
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
            Menu::Invite(invite) => {
                let busy = self.membership.busy_invites.contains(&invite.room_id);
                let who = inviter(&invite).unwrap_or("the sender").to_owned();
                let (accept, decline, ignore) = (view.clone(), view.clone(), view);
                let accept_id = invite.room_id.clone();
                let decline_id = invite.room_id.clone();
                let ignore_id = invite.room_id.clone();
                context
                    .item("Accept", None, busy, move |_, _, cx| {
                        accept
                            .update(cx, |this, cx| this.accept_invite(accept_id.clone(), cx))
                            .ok();
                    })
                    .item("Decline", None, busy, move |_, _, cx| {
                        decline
                            .update(cx, |this, cx| {
                                this.decline_invite(decline_id.clone(), false, cx)
                            })
                            .ok();
                    })
                    .separator()
                    .item(
                        format!("Decline and ignore {who}"),
                        None,
                        busy || invite.inviter_id.is_none(),
                        move |_, _, cx| {
                            ignore
                                .update(cx, |this, cx| {
                                    this.decline_invite(ignore_id.clone(), true, cx)
                                })
                                .ok();
                        },
                    )
            }
            Menu::LeftRoom(room) => {
                let rejoin_id = room.room_id.clone();
                context
                    .item("Rejoin", None, room.banned, move |_, _, cx| {
                        view.update(cx, |this, cx| this.rejoin(rejoin_id.clone(), cx))
                            .ok();
                    })
                    .item("Forget…", None, false, move |_, _, cx| {
                        dialogs.update(cx, |dialogs, cx| {
                            dialogs.open_forget(room.room_id.clone(), room.name.clone(), cx)
                        });
                    })
            }
        })
    }
}
