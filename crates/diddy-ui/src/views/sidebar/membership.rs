//! The sidebar's part of room membership: the invite list, the left rooms,
//! and the menus to create, join and leave rooms.

use std::collections::HashSet;

use diddy_core::{InviteSummary, LeftRoomSummary};
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, Entity, FontWeight, MouseButton, Pixels, Point, div, px};

use super::Sidebar;
use crate::components::{Avatar, Button, ContextMenu, h_flex, v_flex};
use crate::icons::Icon;
use crate::membership_model::{InviteRow, invite_description, invite_rows, inviter};
use crate::theme::ActiveTheme as _;
use crate::views::room_dialogs::RoomDialogs;
use crate::views::room_menu;

pub(super) struct SidebarMembership {
    dialogs: Entity<RoomDialogs>,
    menu: Option<(Point<Pixels>, Menu)>,
    /// Invites being accepted or declined.
    busy_invites: HashSet<String>,
    left_rooms_open: bool,
}

/// What the open context menu is about.
#[derive(Clone)]
pub(super) enum Menu {
    /// The "+" button of the room list.
    Add,
    Room {
        room_id: String,
        name: String,
    },
    Invite(InviteSummary),
    LeftRoom(LeftRoomSummary),
}

impl SidebarMembership {
    pub(super) fn dialogs(&self) -> Entity<RoomDialogs> {
        self.dialogs.clone()
    }

    pub(super) fn new(dialogs: Entity<RoomDialogs>) -> Self {
        Self {
            dialogs,
            menu: None,
            busy_invites: HashSet::new(),
            left_rooms_open: false,
        }
    }
}

impl Sidebar {
    pub(super) fn open_menu(&mut self, at: Point<Pixels>, menu: Menu, cx: &mut Context<Self>) {
        self.membership.menu = Some((at, menu));
        cx.notify();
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
        let invites = self.state.read(cx).invites.clone();
        invite_rows(&invites)
            .into_iter()
            .map(|row| match row {
                InviteRow::Header(label) => div()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(label.to_uppercase())
                    .into_any_element(),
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
        let left = self.state.read(cx).left_rooms.clone();
        if left.is_empty() {
            return Vec::new();
        }
        let open = self.membership.left_rooms_open;
        let header = h_flex()
            .id("left-rooms")
            .px_2()
            .pt_3()
            .pb_1()
            .gap_1()
            .cursor_pointer()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .hover(|el| el.text_color(theme.foreground))
            .child(if open { "▾" } else { "▸" })
            .child(format!("LEFT ROOMS ({})", left.len()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.membership.left_rooms_open = !this.membership.left_rooms_open;
                cx.notify();
            }))
            .into_any_element();
        let mut rows = vec![header];
        if open {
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
        let context = ContextMenu::new(position, dismiss);
        let dialogs = self.membership.dialogs.clone();
        Some(match menu {
            Menu::Add => {
                let create = dialogs.clone();
                let security = self.security.clone();
                let sign_out = self.security.clone();
                context
                    .item("Create room…", None, false, move |_, window, cx| {
                        create.update(cx, |dialogs, cx| dialogs.open_create(window, cx));
                    })
                    .item("Join room…", None, false, move |_, window, cx| {
                        dialogs.update(cx, |dialogs, cx| dialogs.open_join(window, cx));
                    })
                    .separator()
                    // Until the settings view carries the account section.
                    .item("Security…", None, false, move |_, window, cx| {
                        security.update(cx, |security, cx| security.open_panel(window, cx));
                    })
                    .item("Sign out…", None, false, move |_, _, cx| {
                        sign_out.update(cx, |security, cx| security.request_logout(cx));
                    })
            }
            Menu::Room { room_id, name } => {
                let state = self.state.clone();
                let members_of = room_id.clone();
                let context =
                    room_menu::favourite_item(context, &self.room_menu, &room_id, cx).separator();
                let context = room_menu::notification_items(context, &self.room_menu, &room_id, cx)
                    .separator()
                    .item("Members", None, false, move |_, _, cx| {
                        state.update(cx, |state, cx| {
                            state.select_room(members_of.clone(), cx);
                            state.set_show_members(true, cx);
                        });
                    });
                room_menu::settings_item(context, &self.room_menu, &room_id)
                    .separator()
                    .item_with_icon("Leave room…", Icon::ArrowGoLeft, move |_, _, cx| {
                        dialogs.update(cx, |dialogs, cx| {
                            dialogs.open_leave(room_id.clone(), name.clone(), cx)
                        });
                    })
                    .danger()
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
