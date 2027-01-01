//! The member panel, the room header menu and the room dialogs as seen from
//! the workspace, which lays them out.

use diddy_core::{MatrixLink, RoomLink, RoomSummary};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, FontWeight, Pixels, Point, Window, div, px};

use super::Workspace;
use super::header::{count_label, dm_avatar_seed};
use crate::components::{Avatar, ContextMenu, v_flex};
use crate::icons::Icon;
use crate::membership_model::{drawer_room, members_shown};
use crate::rich_text::MentionContext;
use crate::theme::{ActiveTheme as _, fs};
use crate::views::member_panel::{MemberPanel, MemberPanelEvent};
use crate::views::message_body::intent_of;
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
        let shown = members_shown(
            state.show_members,
            crate::settings::get(cx).show_members,
            self.thread_panel().is_some() || self.thread_list().is_some(),
            state.phone,
        );
        if shown != state.show_members {
            self.state
                .update(cx, |state, cx| state.set_show_members(shown, cx));
        }
        let state = self.state.read(cx);
        let wanted = drawer_room(
            state.show_members,
            state.page.as_ref(),
            state.selected_room.as_deref(),
        )
        .map(str::to_owned);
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
            MemberPanelEvent::Close => self.state.update(cx, |state, cx| state.toggle_members(cx)),
            MemberPanelEvent::Invite => {
                let room_id = panel.read(cx).room_id().to_owned();
                self.membership
                    .dialogs
                    .update(cx, |dialogs, cx| dialogs.open_invite(room_id, window, cx));
            }
            MemberPanelEvent::MemberClicked(user) => {
                self.open_profile_card(user.clone(), window, cx)
            }
            MemberPanelEvent::Moderate(user, action) => {
                // The panel's room, which on a space's lobby is the space.
                let room_id = panel.read(cx).room_id().to_owned();
                self.ask_moderation(user.clone(), room_id, *action, window, cx);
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
        self.state.update(cx, |state, cx| state.toggle_members(cx));
    }

    /// Opens the room header's menu with its top right corner at `corner`,
    /// below the "⋮" button.
    pub(super) fn open_room_menu(&mut self, corner: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(room_id) = self.state.read(cx).selected_room.clone() {
            // "Invite" is enabled once the permission has been read.
            self.room_menu
                .update(cx, |room_menu, cx| room_menu.refresh(room_id, cx));
        }
        self.membership.menu = Some(corner);
        self.header.switcher_open = false;
        cx.notify();
    }

    pub(super) fn room_menu_open(&self) -> bool {
        self.membership.menu.is_some()
    }

    pub(super) fn membership_close_menu(&mut self, cx: &mut Context<Self>) {
        self.membership.menu = None;
        cx.notify();
    }

    pub(super) fn render_room_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.membership.menu?;
        let room = self.state.read(cx).selected_room()?;
        let (room_id, name) = (room.id.clone(), room.title().to_owned());
        let view = cx.weak_entity();
        let dismiss = {
            let view = view.clone();
            move |_: &mut Window, cx: &mut gpui::App| {
                view.update(cx, |this, cx| {
                    this.membership.menu = None;
                    cx.notify();
                })
                .ok();
            }
        };
        let toggle = move |_: &mut Window, cx: &mut gpui::App| {
            view.update(cx, |this, cx| {
                this.header.switcher_open = !this.header.switcher_open;
                cx.notify();
            })
            .ok();
        };
        let mut menu = ContextMenu::new(position, dismiss.clone()).align_end();
        // What the narrow header has no room for.
        if self.state.read(cx).phone {
            menu = menu.header(self.room_introduction(room, cx));
            let members = cx.weak_entity();
            let (threads, pins) = (cx.weak_entity(), cx.weak_entity());
            menu = menu
                .item_with_icon(diddy_i18n::t!("Members"), Icon::User, move |_, _, cx| {
                    members
                        .update(cx, |this, cx| {
                            this.membership_close_menu(cx);
                            this.toggle_members(cx);
                        })
                        .ok();
                })
                .item_with_icon(
                    diddy_i18n::t!("Threads"),
                    Icon::Message,
                    move |_, window, cx| {
                        threads
                            .update(cx, |this, cx| {
                                this.membership_close_menu(cx);
                                this.toggle_thread_list(window, cx);
                            })
                            .ok();
                    },
                )
                .item_with_icon(
                    diddy_i18n::t!("Pinned Messages"),
                    Icon::Pin,
                    move |_, _, cx| {
                        pins.update(cx, |this, cx| {
                            this.membership_close_menu(cx);
                            this.open_pins(cx);
                        })
                        .ok();
                    },
                )
                .separator();
        }
        Some(room_menu::room_items(
            &room_menu::RoomEntry::HEADER_GROUPS,
            menu,
            &self.room_menu,
            &self.membership.dialogs,
            &room_id,
            &name,
            self.header.switcher_open,
            toggle,
            dismiss,
            cx,
        ))
    }

    /// The room at the head of its menu on a phone: its picture, name and who is there.
    fn room_introduction(&self, room: &RoomSummary, cx: &gpui::App) -> AnyElement {
        const PICTURE: f32 = 72.;
        let theme = cx.theme().clone();
        let (picture, presence) = self.room_picture(room, cx);
        let detail = count_label(room.is_direct, room.member_count, None, presence);
        v_flex()
            .items_center()
            .gap(px(2.))
            .child(
                Avatar::new(room.title().to_owned())
                    .seed(dm_avatar_seed(room).unwrap_or(&room.id).to_owned())
                    .image(picture)
                    .size(px(PICTURE)),
            )
            .child(
                div()
                    .pt(px(8.))
                    .max_w_full()
                    .text_center()
                    .line_clamp(2)
                    .text_size(fs(20.))
                    .line_height(fs(25.))
                    .font_weight(FontWeight::BOLD)
                    .child(room.title().to_owned()),
            )
            .children(detail.map(|detail| {
                div()
                    .text_size(fs(13.))
                    .line_height(fs(18.))
                    .text_color(theme.muted_foreground)
                    .child(detail)
            }))
            .into_any_element()
    }

    pub(super) fn member_panel(&self, width: Pixels) -> Option<AnyElement> {
        self.membership
            .panel
            .as_ref()
            .map(|panel| crate::views::member_panel::cached(panel, width).into_any_element())
    }

    /// Opens what a link of another program leads to, as a click on it in a
    /// message does.
    pub(crate) fn open_outside_link(
        &mut self,
        link: MatrixLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.membership
            .dialogs
            .update(cx, |dialogs, cx| dialogs.close(cx));
        self.on_intent(&intent_of(link, &MentionContext::default()), window, cx);
    }

    /// Whether [`Self::open_outside_link`] has to wait for an open dialog.
    pub(crate) fn in_unfinished_dialog(&self, cx: &gpui::App) -> bool {
        self.membership.dialogs.read(cx).is_unfinished()
    }

    /// Opens a room, or a message in it, that someone mentioned or linked to:
    /// one we are in is shown, any other is offered in the join dialog.
    pub(super) fn open_linked_room(
        &mut self,
        link: &RoomLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let known = (state.mentioned_room(&link.room))
            .map(|room| room.id.clone())
            .filter(|room| state.is_joined(room));
        if known.is_some() {
            return self.show_linked_room(link, known, window, cx);
        }
        // Which room an alias stands for is for the core or the server to say.
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let joined = self.state.read(cx).core().joined_room_at(link.room.clone());
        let link = link.clone();
        cx.spawn_in(window, async move |this, cx| {
            let room = joined.await.ok().flatten();
            this.update_in(cx, |this, window, cx| {
                if this.state.read(cx).is_still_asked(ticket) {
                    this.show_linked_room(&link, room, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// [`Self::open_linked_room`] once it is known which of our rooms `link`
    /// leads to, if any.
    fn show_linked_room(
        &mut self,
        link: &RoomLink,
        joined: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (joined, link.event_id.clone()) {
            (Some(room), Some(event)) => self
                .state
                .update(cx, |state, cx| state.open_event(room, event, cx)),
            (Some(room), None) => self
                .state
                .update(cx, |state, cx| state.reveal_room(room, cx)),
            (None, _) => self.membership.dialogs.update(cx, |dialogs, cx| {
                dialogs.open_join_at(&link.address(), window, cx)
            }),
        }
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
