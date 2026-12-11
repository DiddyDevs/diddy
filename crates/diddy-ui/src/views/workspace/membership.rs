//! The member panel, the room header menu and the room dialogs as seen from
//! the workspace, which lays them out.

use gpui::prelude::*;
use gpui::{AnyElement, Entity, Pixels, Point, Window};

use super::Workspace;
use crate::components::ContextMenu;
use crate::icons::Icon;
use crate::views::member_panel::{MemberPanel, MemberPanelEvent};
use crate::views::profile_card::ProfileCard;
use crate::views::room_dialogs::RoomDialogs;
use crate::views::room_menu;

pub(super) struct MembershipUi {
    pub(super) dialogs: Entity<RoomDialogs>,
    panel: Option<Entity<MemberPanel>>,
    /// Where the room header menu is open.
    menu: Option<Point<Pixels>>,
}

impl MembershipUi {
    pub(super) fn new(cx: &mut Context<Workspace>) -> Self {
        let dialogs = cx.new(RoomDialogs::new);
        cx.observe(&dialogs, |_, _, cx| cx.notify()).detach();
        Self {
            dialogs,
            panel: None,
            menu: None,
        }
    }
}

impl Workspace {
    /// Keeps the member panel on the selected room while it is switched on.
    pub(super) fn sync_member_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // There is room for one side panel. Opening a thread or the thread
        // list switches the members off, so both only mean they were asked for
        // just now.
        if self.state.read(cx).show_members
            && (self.thread_panel().is_some() || self.thread_list().is_some())
        {
            self.close_thread_panel(cx);
        }
        let state = self.state.read(cx);
        let wanted = state
            .show_members
            .then(|| state.selected_room.clone())
            .flatten();
        let shown = self
            .membership
            .panel
            .as_ref()
            .map(|panel| panel.read(cx).room_id().to_owned());
        if wanted == shown {
            return;
        }
        self.membership.menu = None;
        // Drop the old panel first: it stops watching its room on drop.
        self.membership.panel = None;
        if let Some(room_id) = wanted {
            let panel = cx.new(|cx| MemberPanel::new(room_id, window, cx));
            cx.subscribe_in(&panel, window, Self::on_member_panel)
                .detach();
            self.membership.panel = Some(panel);
        }
        cx.notify();
    }

    fn on_member_panel(
        &mut self,
        panel: &Entity<MemberPanel>,
        event: &MemberPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            MemberPanelEvent::Close => self
                .state
                .update(cx, |state, cx| state.set_show_members(false, cx)),
            MemberPanelEvent::Invite => {
                let room_id = panel.read(cx).room_id().to_owned();
                self.membership
                    .dialogs
                    .update(cx, |dialogs, cx| dialogs.open_invite(room_id, window, cx));
            }
            MemberPanelEvent::MemberClicked(user) => {
                self.open_profile_card(user.clone(), window, cx)
            }
        }
    }

    /// Highlights `user_id` in the member panel while their profile card is
    /// open.
    pub(super) fn member_panel_shows_profile(
        &mut self,
        user_id: &str,
        card: &Entity<ProfileCard>,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.membership.panel.clone() else {
            return;
        };
        let user_id = user_id.to_owned();
        panel.update(cx, |panel, cx| {
            panel.set_open_profile(Some(user_id.clone()), cx)
        });
        let panel = panel.downgrade();
        cx.observe_release(card, move |_, _, cx| {
            panel
                .update(cx, |panel, cx| panel.profile_closed(&user_id, cx))
                .ok();
        })
        .detach();
    }

    pub(super) fn toggle_members(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.set_show_members(!state.show_members, cx)
        });
    }

    /// "Members" and the "⋯" menu in the room header.
    pub(super) fn open_room_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.membership.menu = Some(position);
        cx.notify();
    }

    pub(super) fn render_room_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.membership.menu?;
        let room = self.state.read(cx).selected_room()?;
        let (room_id, name) = (room.id.clone(), room.title().to_owned());
        let view = cx.weak_entity();
        let dialogs = self.membership.dialogs.clone();
        // Inviting lives in the member panel, which knows whether the user
        // may.
        let menu = ContextMenu::new(position, move |_, cx| {
            view.update(cx, |this, cx| {
                this.membership.menu = None;
                cx.notify();
            })
            .ok();
        });
        let menu = search_item(menu, &room_id);
        let menu = room_menu::notification_items(menu, &self.room_menu, &room_id, cx).separator();
        Some(
            room_menu::settings_item(menu, &self.room_menu, &room_id)
                .separator()
                .item_with_icon("Leave room…", Icon::ArrowGoLeft, move |_, _, cx| {
                    dialogs.update(cx, |dialogs, cx| {
                        dialogs.open_leave(room_id.clone(), name.clone(), cx)
                    });
                })
                .danger(),
        )
    }

    pub(super) fn member_panel(&self) -> Option<AnyElement> {
        self.membership
            .panel
            .clone()
            .map(IntoElement::into_any_element)
    }

    /// Opens a room someone mentioned: one we are in is shown, any other (or an
    /// address) is offered in the join dialog.
    pub(super) fn open_mentioned_room(
        &mut self,
        room: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        if state.read(cx).is_joined(room) {
            let room = room.to_owned();
            state.update(cx, |state, cx| state.reveal_room(room, cx));
            return;
        }
        self.membership
            .dialogs
            .update(cx, |dialogs, cx| dialogs.open_join_at(room, window, cx));
    }

    /// The open room dialog, to be near the end of the workspace.
    pub(super) fn room_dialogs(&self, cx: &Context<Self>) -> Option<Entity<RoomDialogs>> {
        self.membership
            .dialogs
            .read(cx)
            .is_open()
            .then(|| self.membership.dialogs.clone())
    }
}

/// "Search Messages": message search limited to the room, as the first entry
/// of the previous client's room menu.
fn search_item(menu: ContextMenu, room_id: &str) -> ContextMenu {
    let scope = crate::search_model::SearchScope::Room(room_id.to_owned());
    menu.item("Search Messages", None, false, move |_, _, cx| {
        let page = crate::state::Page::MessageSearch(scope.clone());
        crate::state::AppState::global(cx).update(cx, |state, cx| state.open_page(page, cx));
    })
}
