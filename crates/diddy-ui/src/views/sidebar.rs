//! Space rail, room list and the account footer.

mod membership;
mod spaces;

use diddy_core::{Presence, RoomSummary, SessionState, SpaceSummary, SyncState};
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    ElementId, Entity, FocusHandle, FontWeight, MouseButton, SharedString, Window, div, px, svg,
};

use self::membership::{Menu, SidebarMembership};
use self::spaces::TileTarget;
use super::SecurityCenter;
use super::room_dialogs::RoomDialogs;
use super::room_menu::RoomMenu;
use super::settings::OpenSettings;
use crate::assets::{BELL_OFF, LOGO_MARK};
use crate::components::{
    Avatar, Button, InputEvent, StatusMenu, StatusMenuEvent, TextInput, Tooltip, h_flex, v_flex,
};
use crate::rail::{self, ListEntry, RailSelection, Unread};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, Theme};

const RAIL_WIDTH: f32 = 64.;
const LIST_WIDTH: f32 = 240.;

pub struct Sidebar {
    state: Entity<AppState>,
    /// Owns the security panel and the guarded sign-out.
    security: Entity<SecurityCenter>,
    /// Matrix ID field of the "new direct message" form.
    dm_input: Entity<TextInput>,
    dm_form_open: bool,
    dm_busy: bool,
    dm_error: Option<SharedString>,
    /// Open while the user picks a presence; `None` when closed.
    status_menu: Option<Entity<StatusMenu>>,
    /// Typed but not yet sent; applied when the menu closes or a state is picked.
    pending_status: Option<String>,
    /// Invites, left rooms and the room menus.
    membership: SidebarMembership,
    /// Provides the notification and settings entries of a room's menu.
    room_menu: Entity<RoomMenu>,
    /// An anchor for actions dispatched from here: with nothing focused they
    /// would never reach the handlers on the window's root view.
    focus_handle: FocusHandle,
}

impl Sidebar {
    pub fn new(
        security: Entity<SecurityCenter>,
        dialogs: Entity<RoomDialogs>,
        room_menu: Entity<RoomMenu>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();

        let dm_input = cx.new(|cx| TextInput::new(window, cx).placeholder("@user:example.org"));
        cx.subscribe_in(
            &dm_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.start_dm(window, cx);
                }
            },
        )
        .detach();

        Self {
            state,
            security,
            dm_input,
            dm_form_open: false,
            dm_busy: false,
            dm_error: None,
            status_menu: None,
            pending_status: None,
            membership: SidebarMembership::new(dialogs),
            room_menu,
            focus_handle: cx.focus_handle(),
        }
    }

    fn toggle_status_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.status_menu.take().is_some() {
            self.apply_status(None, cx);
            cx.notify();
            return;
        }
        let own = self.state.read(cx).own_presence.clone();
        self.pending_status = None;
        let menu =
            cx.new(|cx| StatusMenu::new(window, cx, own.presence, own.status_message.as_deref()));
        cx.subscribe_in(
            &menu,
            window,
            |this, _, event: &StatusMenuEvent, window, cx| match event {
                StatusMenuEvent::PresenceSelected(presence) => {
                    this.apply_status(Some(*presence), cx)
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
            },
        )
        .detach();
        self.status_menu = Some(menu);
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

    /// Warns first if signing out would lose the encrypted history.
    fn logout(&mut self, cx: &mut Context<Self>) {
        self.security
            .update(cx, |security, cx| security.request_logout(cx));
    }

    fn toggle_dm_form(&mut self, cx: &mut Context<Self>) {
        if self.dm_busy {
            return;
        }
        self.dm_form_open = !self.dm_form_open;
        self.dm_error = None;
        cx.notify();
    }

    fn start_dm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dm_busy {
            return;
        }
        let user_id = self.dm_input.read(cx).value().trim().to_string();
        if !rail::looks_like_user_id(&user_id) {
            self.dm_error = Some("Enter a Matrix ID like @alice:example.org.".into());
            cx.notify();
            return;
        }
        self.dm_busy = true;
        self.dm_error = None;
        cx.notify();

        let start = self.state.read(cx).core().start_dm(user_id);
        cx.spawn_in(window, async move |this, cx| {
            let result = start.await;
            this.update_in(cx, |this, window, cx| {
                this.dm_busy = false;
                match result {
                    Ok(room_id) => {
                        this.dm_form_open = false;
                        this.dm_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.state.update(cx, |state, cx| {
                            state.select_rail(RailSelection::DirectMessages, cx);
                            state.select_room_when_available(room_id, cx);
                        });
                    }
                    Err(err) => this.dm_error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let exploring = state.page == Some(Page::Explore);
        // Explore takes the highlight from whatever the list next to it shows.
        let selection = (!exploring).then(|| state.rail.clone());
        let rooms = state.rooms.clone();
        let spaces = state.spaces.clone();
        let invite_count = state.invites.len();

        let home = self.rail_tile(
            "rail-home".into(),
            "Home".into(),
            selection == Some(RailSelection::Home),
            rail::unread_for(&RailSelection::Home, &rooms, &spaces),
            svg()
                .path(LOGO_MARK)
                .size(px(22.))
                .text_color(theme.primary),
            RailSelection::Home.into(),
            &theme,
            cx,
        );
        let dms = self.rail_tile(
            "rail-dms".into(),
            "Direct messages".into(),
            selection == Some(RailSelection::DirectMessages),
            rail::unread_for(&RailSelection::DirectMessages, &rooms, &spaces),
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child("DM"),
            RailSelection::DirectMessages.into(),
            &theme,
            cx,
        );
        let invites = (invite_count > 0).then(|| {
            self.rail_tile(
                "rail-invites".into(),
                "Invites".into(),
                selection == Some(RailSelection::Invites),
                rail::invite_badge(invite_count),
                div().text_lg().child("✉"),
                RailSelection::Invites.into(),
                &theme,
                cx,
            )
        });
        let explore = self.rail_tile(
            "rail-explore".into(),
            "Explore public rooms".into(),
            exploring,
            Unread::default(),
            div().text_lg().child("⌕"),
            TileTarget::Page(Page::Explore),
            &theme,
            cx,
        );
        let tiles: Vec<_> = rail::top_level_spaces(&spaces)
            .into_iter()
            .map(|space| {
                let target = RailSelection::Space(space.id.clone());
                self.rail_tile(
                    ElementId::Name(format!("rail-{}", space.id).into()),
                    space.name.clone().into(),
                    selection.as_ref() == Some(&target),
                    rail::unread_for(&target, &rooms, &spaces),
                    Avatar::new(space.name.clone())
                        .image(space.avatar_url.clone())
                        .size(px(40.)),
                    target.into(),
                    &theme,
                    cx,
                )
            })
            .collect();

        v_flex()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .py_2()
            .gap_1()
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(home)
            .child(dms)
            .children(invites)
            .child(explore)
            .child(div().mx_4().my_1().h(px(1.)).bg(theme.sidebar_border))
            .child(
                v_flex()
                    .id("space-rail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_1()
                    .children(tiles),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn rail_tile<B: IntoElement + 'static>(
        &self,
        id: ElementId,
        tooltip: SharedString,
        selected: bool,
        unread: Unread,
        body: B,
        target: TileTarget,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<B> {
        h_flex()
            .w_full()
            .h(px(44.))
            .justify_center()
            .relative()
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .w(px(4.))
                        .h(px(24.))
                        .rounded_r_md()
                        .bg(theme.foreground),
                )
            })
            .child(
                div()
                    .id(id)
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(40.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if selected {
                        theme.list_active
                    } else {
                        theme.list_hover
                    })
                    .hover(|el| el.bg(theme.list_active))
                    .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
                    .child(body)
                    .children((!unread.is_empty()).then(|| {
                        div()
                            .absolute()
                            .bottom(px(-2.))
                            .right(px(-2.))
                            .child(unread_badge(unread, theme))
                    }))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_tile(target.clone(), cx)),
                    ),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let selected = state.selected_room.clone();
        let selection = state.rail.clone();
        let rooms = state.rooms.clone();
        let spaces = state.spaces.clone();
        let collapsed = state.collapsed_spaces.clone();
        let title = rail::title(&selection, &spaces).to_owned();
        let sync = state.sync.clone();

        let entries = rail::room_list(&selection, &rooms, &spaces, &collapsed);
        let in_invites = selection == RailSelection::Invites;
        let empty = (entries.is_empty() && !in_invites).then(|| {
            div()
                .p_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(match selection {
                    RailSelection::DirectMessages => "No direct messages yet.",
                    _ => "No rooms here.",
                })
        });
        let membership_rows = match selection {
            RailSelection::Invites => self.render_invites(cx),
            RailSelection::Home => self.render_left_rooms(cx),
            _ => Vec::new(),
        };
        let rows: Vec<_> = entries
            .iter()
            .map(|entry| match entry {
                ListEntry::Room { room, depth } => {
                    let active = selected.as_deref() == Some(room.id.as_str());
                    self.render_room_item(room, *depth, active, cx)
                        .into_any_element()
                }
                ListEntry::Header {
                    space,
                    depth,
                    collapsed,
                    unread,
                } => self
                    .render_space_header(space, *depth, *collapsed, *unread, cx)
                    .into_any_element(),
            })
            .collect();

        let in_dms = selection == RailSelection::DirectMessages;
        v_flex()
            .w(px(LIST_WIDTH))
            .h_full()
            .flex_none()
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().flex_1())
                    .when(in_dms, |el| {
                        el.child(
                            Button::new("new-dm", "+")
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_dm_form(cx))),
                        )
                    })
                    .when(!in_dms && !in_invites, |el| {
                        el.child(Button::new("add-room", "+").ghost().on_click(cx.listener(
                            |this, event: &gpui::ClickEvent, _, cx| {
                                this.open_menu(event.position(), Menu::Add, cx)
                            },
                        )))
                    })
                    .child(sync_badge(&sync, &theme)),
            )
            .when(in_dms && self.dm_form_open, |el| {
                el.child(self.render_dm_form(&theme, cx))
            })
            .child(
                v_flex()
                    .id("room-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_2()
                    .gap_0p5()
                    .children(empty)
                    .children(rows)
                    .children(membership_rows),
            )
    }

    fn render_dm_form(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .mx_2()
            .mb_2()
            .p_2()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .child(div().text_sm().child("Start a direct message"))
            .child(self.dm_input.clone())
            .children(
                self.dm_error
                    .clone()
                    .map(|error| div().text_sm().text_color(theme.danger).child(error)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("dm-cancel", "Cancel")
                            .ghost()
                            .disabled(self.dm_busy)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_dm_form(cx))),
                    )
                    .child(
                        Button::new("dm-start", "Start chat")
                            .primary()
                            .loading(self.dm_busy)
                            .on_click(cx.listener(|this, _, window, cx| this.start_dm(window, cx))),
                    ),
            )
    }

    fn render_space_header(
        &self,
        space: &SpaceSummary,
        depth: usize,
        collapsed: bool,
        unread: Unread,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let space_id = space.id.clone();
        h_flex()
            .id(ElementId::Name(format!("space-{}", space.id).into()))
            .pl(px(8. + depth as f32 * 12.))
            .pr_2()
            .pt_2()
            .pb_1()
            .gap_1()
            .cursor_pointer()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .hover(|el| el.text_color(theme.foreground))
            .child(if collapsed { "▸" } else { "▾" })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(space.name.to_uppercase()),
            )
            // Folded sections keep their unread count visible.
            .children((collapsed && !unread.is_empty()).then(|| unread_badge(unread, &theme)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.toggle_space_collapsed(&space_id, cx));
            }))
    }

    fn render_room_item(
        &self,
        room: &RoomSummary,
        depth: usize,
        active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let room_id = room.id.clone();
        let unread = Unread::of(room);
        let muted = room.is_muted();
        let title = room.title().to_owned();
        let menu = Menu::Room {
            room_id: room.id.clone(),
            name: title.clone(),
        };

        h_flex()
            .id(ElementId::Name(SharedString::from(room.id.clone())))
            .pl(px(8. + depth as f32 * 12.))
            .pr_2()
            .py_1p5()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .when(active, |el| el.bg(theme.list_active))
            .hover(|el| el.bg(theme.list_hover))
            .child(
                Avatar::new(title.clone())
                    .image(room.avatar_url.clone())
                    .size(px(28.)),
            )
            .child(div().flex_1().min_w_0().truncate().child(title))
            .children(muted.then(|| {
                svg()
                    .path(BELL_OFF)
                    .size(px(14.))
                    .flex_none()
                    .text_color(theme.muted_foreground)
            }))
            .children((unread.notifications > 0).then(|| unread_badge(unread, &theme)))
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
        h_flex()
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .id("own-status")
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.list_hover))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_status_menu(window, cx)),
                    )
                    .child(
                        Avatar::new(user_id.clone())
                            .image(own_avatar)
                            .size(px(28.))
                            .presence(own.presence),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(user_id))
                            .children(own.status_message.map(|message| {
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(message)
                            })),
                    ),
            )
            .child(
                Button::new("security", "Security")
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.security
                            .update(cx, |security, cx| security.open_panel(window, cx));
                    })),
            )
            .child(
                Button::new("logout", "Sign out")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.logout(cx))),
            )
    }
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .track_focus(&self.focus_handle)
            .relative()
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.render_rail(cx))
                    .child(self.render_list(cx)),
            )
            .child(self.render_footer(cx))
            .children(
                self.status_menu
                    .clone()
                    .map(|menu| div().absolute().bottom(px(60.)).left(px(8.)).child(menu)),
            )
            .children(self.render_menu(cx))
    }
}

/// Red-ish for mentions, grey for plain unread messages.
fn unread_badge(unread: Unread, theme: &Theme) -> impl IntoElement + use<> {
    let color = if unread.highlights > 0 {
        theme.primary
    } else {
        theme.muted_foreground
    };
    div()
        .px_1p5()
        .rounded_full()
        .bg(color)
        .text_xs()
        .text_color(theme.background)
        .child(unread.notifications.to_string())
}

fn sync_badge(sync: &SyncState, theme: &Theme) -> impl IntoElement {
    let (text, color) = match sync {
        SyncState::Running => ("connected", theme.success),
        SyncState::Idle => ("connecting…", theme.muted_foreground),
        SyncState::Offline => ("offline", theme.warning),
        SyncState::Error(_) => ("error", theme.danger),
    };
    div().text_xs().text_color(color).child(text)
}
