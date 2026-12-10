//! Space rail, room list and the account footer.

mod lobby;
mod membership;

use diddy_core::{Presence, RoomSummary, SessionState, SpaceSummary, SyncState};
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    ElementId, Entity, FocusHandle, FontWeight, MouseButton, SharedString, Window, div, px,
};

use self::membership::{Menu, SidebarMembership};
use super::SecurityCenter;
use super::connections::OpenConnections;
use super::room_dialogs::RoomDialogs;
use super::room_menu::RoomMenu;
use super::settings::OpenSettings;
use crate::components::{
    Avatar, Button, InputEvent, StatusMenu, StatusMenuEvent, TextInput, Tooltip, h_flex, icon,
    icon_20, v_flex,
};
use crate::icons::Icon;
use crate::rail::{self, ListEntry, RailSelection, Unread};
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};

/// Space rail width, list column width and header height of the previous client.
pub const RAIL_WIDTH: f32 = 66.;
const LIST_WIDTH: f32 = 272.;
pub const HEADER_HEIGHT: f32 = 54.;
/// Rail buttons and the avatars inside them.
const TILE: f32 = 42.;

pub struct Sidebar {
    state: Entity<AppState>,
    /// Owns the security panel and the guarded sign-out.
    security: Entity<SecurityCenter>,
    /// Matrix ID field of the "new direct message" form.
    dm_input: Entity<TextInput>,
    dm_form_open: bool,
    dm_busy: bool,
    dm_error: Option<SharedString>,
    /// Message of the last planned feature that is not implemented yet.
    notice: Option<SharedString>,
    /// The "Rooms" category of Home is folded.
    rooms_folded: bool,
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
            notice: None,
            rooms_folded: false,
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
                StatusMenuEvent::OpenConnections => {
                    this.status_menu = None;
                    window.dispatch_action(OpenConnections.boxed_clone(), cx);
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

    /// Reports a planned feature whose backend is still open (`diddy_core::planned`).
    fn show_not_implemented(
        &mut self,
        request: diddy_core::CoreFuture<impl Send + 'static>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                this.update(cx, |this, cx| {
                    this.notice = Some(format!("{err:#}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn render_rail(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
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
            icon(Icon::Home, px(24.))
                .filled(selection == Some(RailSelection::Home))
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.select_rail(RailSelection::Home, cx));
            }),
        );
        let dms = self.rail_tile(
            "rail-dms".into(),
            "Direct messages".into(),
            selection == Some(RailSelection::DirectMessages),
            rail::unread_for(&RailSelection::DirectMessages, &rooms, &spaces),
            icon(Icon::Message, px(24.))
                .filled(selection == Some(RailSelection::DirectMessages))
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.state.update(cx, |state, cx| {
                    state.select_rail(RailSelection::DirectMessages, cx)
                });
            }),
        );
        // The previous client always shows its Inbox; Diddy only has invites
        // so far, so the tile appears while there are any (#49 is the rest).
        let invites = (invite_count > 0).then(|| {
            self.rail_tile(
                "rail-invites".into(),
                "Invites".into(),
                selection == Some(RailSelection::Invites),
                rail::invite_badge(invite_count),
                icon(Icon::Inbox, px(24.))
                    .filled(selection == Some(RailSelection::Invites))
                    .into_any_element(),
                &theme,
                cx.listener(|this, _, _, cx| {
                    this.state.update(cx, |state, cx| {
                        state.select_rail(RailSelection::Invites, cx)
                    });
                }),
            )
        });
        let tiles: Vec<_> = rail::top_level_spaces(&spaces)
            .into_iter()
            .map(|space| {
                let target = RailSelection::Space(space.id.clone());
                let for_click = target.clone();
                self.rail_tile(
                    ElementId::Name(format!("rail-{}", space.id).into()),
                    space.name.clone().into(),
                    selection.as_ref() == Some(&target),
                    rail::unread_for(&target, &rooms, &spaces),
                    Avatar::new(space.name.clone())
                        .seed(space.id.clone())
                        .image(space.avatar_url.clone())
                        .tinted()
                        .letters(2)
                        .radius(radius::ROW)
                        .size(px(TILE))
                        .into_any_element(),
                    &theme,
                    cx.listener(move |this, _, _, cx| {
                        let target = for_click.clone();
                        this.state
                            .update(cx, |state, cx| state.select_rail(target, cx));
                    }),
                )
            })
            .collect();
        let explore = self.rail_tile(
            "rail-explore".into(),
            "Explore public rooms".into(),
            exploring,
            Unread::default(),
            icon(Icon::Explore, px(24.))
                .filled(exploring)
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_page(Page::Explore, cx));
            }),
        );
        let create = self.rail_tile(
            "rail-create".into(),
            "Create or join a space".into(),
            false,
            Unread::default(),
            icon(Icon::Plus, px(24.)).into_any_element(),
            &theme,
            cx.listener(|this, _, window, cx| {
                this.membership
                    .dialogs()
                    .update(cx, |dialogs, cx| dialogs.open_create_space(window, cx));
            }),
        );
        let divider = || {
            h_flex()
                .h(px(9.))
                .w_full()
                .justify_center()
                .child(div().w(px(28.)).h(px(1.)).bg(theme.border))
        };
        let group = || {
            v_flex()
                .w_full()
                .flex_none()
                .items_center()
                .py(px(8.))
                .gap(px(8.))
        };

        v_flex()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .child(group().child(home).child(dms).children(invites))
            .child(divider())
            .child(
                v_flex()
                    .id("space-rail")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(group().children(tiles)),
            )
            .child(divider())
            .child(group().child(explore).child(create))
            .into_any_element()
    }

    /// One 42 px button of the space rail, with the selection pill on the left.
    #[allow(clippy::too_many_arguments)]
    fn rail_tile<F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>(
        &self,
        id: ElementId,
        tooltip: SharedString,
        selected: bool,
        unread: Unread,
        body: gpui::AnyElement,
        theme: &Theme,
        on_click: F,
    ) -> impl IntoElement + use<F> {
        let hover = theme.list_hover;
        let selected_bg = theme.foreground.opacity(0.11);
        h_flex()
            .w_full()
            .h(px(TILE))
            .justify_center()
            .relative()
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(7.))
                        .w(px(4.))
                        .h(px(28.))
                        .rounded_r(px(4.))
                        .bg(theme.primary),
                )
            })
            .child(
                div()
                    .id(id)
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(TILE))
                    .rounded(radius::ROW)
                    .cursor_pointer()
                    .text_color(if selected {
                        theme.foreground
                    } else {
                        theme.foreground.opacity(0.78)
                    })
                    .when(selected, |el| el.bg(selected_bg))
                    .hover(move |el| el.bg(hover))
                    .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
                    .child(body)
                    .children((!unread.is_empty()).then(|| {
                        div()
                            .absolute()
                            .top(px(-5.))
                            .right(px(-5.))
                            .child(unread_badge(unread, theme))
                    }))
                    .on_click(on_click),
            )
    }

    /// One row of the Home / Add menu: icon, label, 36 px high.
    fn nav_row<F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>(
        &self,
        id: &'static str,
        glyph: Icon,
        label: &'static str,
        theme: &Theme,
        on_click: F,
    ) -> impl IntoElement + use<F> {
        let hover = theme.list_hover;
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
                    .text_size(px(font_size::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            )
            .on_click(on_click)
    }

    /// Collapsible category title ("Rooms").
    fn category_header<F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>(
        &self,
        id: &'static str,
        label: &'static str,
        folded: bool,
        theme: &Theme,
        on_click: F,
    ) -> impl IntoElement + use<F> {
        let hover = theme.list_hover;
        h_flex().h(px(32.)).w_full().flex_none().px(px(4.)).child(
            h_flex()
                .id(id)
                .h(px(26.))
                .px(px(8.))
                .gap(px(4.))
                .rounded(radius::CONTROL)
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .child(icon(
                    if folded {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronBottom
                    },
                    px(14.),
                ))
                .child(
                    div()
                        .text_size(px(font_size::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground.opacity(0.78))
                        .child(label),
                )
                .on_click(on_click),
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
        let in_home = selection == RailSelection::Home;
        let empty = (entries.is_empty() && !in_invites).then(|| {
            div()
                .p_2()
                .text_size(px(font_size::BODY))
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
        let rows: Vec<_> = if in_home && self.rooms_folded {
            Vec::new()
        } else {
            entries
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
                .collect()
        };

        let dialogs = self.membership.dialogs();
        let join_dialogs = dialogs.clone();
        let home_actions = in_home.then(|| {
            v_flex()
                .flex_none()
                .gap(px(0.))
                .child(self.nav_row(
                    "home-create",
                    Icon::Plus,
                    "Create Room",
                    &theme,
                    move |_, window, cx| {
                        dialogs.update(cx, |dialogs, cx| dialogs.open_create(window, cx))
                    },
                ))
                .child(self.nav_row(
                    "home-join",
                    Icon::Link,
                    "Join with Address",
                    &theme,
                    move |_, window, cx| {
                        join_dialogs.update(cx, |dialogs, cx| dialogs.open_join(window, cx))
                    },
                ))
                .child(self.nav_row(
                    "home-new-message",
                    Icon::Mention,
                    "New Message",
                    &theme,
                    cx.listener(|this, _, _, cx| this.toggle_dm_form(cx)),
                ))
                .child(self.nav_row(
                    "home-search",
                    Icon::Search,
                    "Message Search",
                    &theme,
                    cx.listener(|this, _, _, cx| {
                        let request =
                            this.state
                                .read(cx)
                                .core()
                                .search_messages(String::new(), None, None);
                        this.show_not_implemented(request, cx);
                    }),
                ))
                .child(div().h(px(12.)).flex_none())
                .child(self.category_header(
                    "home-rooms",
                    "Rooms",
                    self.rooms_folded,
                    &theme,
                    cx.listener(|this, _, _, cx| {
                        this.rooms_folded = !this.rooms_folded;
                        cx.notify();
                    }),
                ))
        });

        let space_actions = self.space_actions(&selection, &theme, cx);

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
                            .text_size(px(font_size::CALLOUT))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().flex_1())
                    .child(sync_badge(&sync, &theme))
                    .child(
                        div()
                            .id("list-menu")
                            .size(px(36.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(radius::CONTROL)
                            .cursor_pointer()
                            .hover(|el| el.bg(cx.theme().list_hover))
                            .child(icon(Icon::VerticalDots, px(20.)))
                            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                                this.open_menu(event.position(), Menu::Add, cx)
                            })),
                    ),
            )
            .children(self.notice.clone().map(|notice| {
                div()
                    .id("list-notice")
                    .mx(px(8.))
                    .mt(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(radius::CONTROL)
                    .bg(theme.primary_container)
                    .text_color(theme.primary_on_container)
                    .text_size(px(font_size::CAPTION))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notice = None;
                        cx.notify();
                    }))
                    .child(notice)
            }))
            .when(self.dm_form_open, |el| {
                el.child(self.render_dm_form(&theme, cx))
            })
            .child(
                v_flex()
                    .id("room-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pt(px(8.))
                    .gap(px(0.))
                    .children(home_actions)
                    .children(space_actions)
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
        let hover = theme.list_hover;
        h_flex()
            .id(ElementId::Name(format!("space-{}", space.id).into()))
            .h(px(32.))
            .flex_none()
            .pl(px(8. + depth as f32 * 12.))
            .pr_2()
            .gap(px(4.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .text_size(px(font_size::CAPTION))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.foreground.opacity(0.78))
            .hover(move |el| el.bg(hover))
            .child(icon(
                if collapsed {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronBottom
                },
                px(14.),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(space.name.clone()),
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
        let hover = theme.list_hover;
        // Unread rooms are set in semibold, like the previous client.
        let weight = if unread.notifications > 0 {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        };
        let leading = if room.is_direct {
            let seed = room.dm_user_id.clone().unwrap_or_else(|| room.id.clone());
            Avatar::new(title.clone())
                .seed(seed)
                .image(room.avatar_url.clone())
                .tinted()
                .size(px(24.))
                .into_any_element()
        } else {
            div()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon_20(Icon::Hash))
                .into_any_element()
        };

        h_flex()
            .id(ElementId::Name(SharedString::from(room.id.clone())))
            .h(px(36.))
            .flex_none()
            .pl(px(8. + depth as f32 * 12.))
            .pr(px(12.))
            .gap(px(8.))
            .rounded(radius::ROW)
            .cursor_pointer()
            .text_size(px(font_size::BODY))
            .font_weight(weight)
            .when(active, |el| el.bg(theme.list_active))
            .when(!active, |el| el.hover(move |el| el.bg(hover)))
            // Rooms without unread messages are set in a softer colour.
            .text_color(if unread.notifications > 0 || active {
                theme.foreground
            } else {
                theme.foreground.opacity(0.65)
            })
            .child(leading)
            .child(div().flex_1().min_w_0().truncate().child(title))
            .children(muted.then(|| icon(Icon::BellMute, px(14.)).color(theme.muted_foreground)))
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

    /// The user panel: avatar with name and status, then the call controls and
    /// the settings button.
    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = match &state.session {
            SessionState::LoggedIn { user_id, .. } => user_id.clone(),
            _ => String::new(),
        };
        let own = state.own_presence.clone();
        let own_avatar = state.own_avatar_url.clone();
        let own_name = state.profile(&user_id).map_or_else(
            || state_display_name(&user_id),
            |profile| profile.name().to_owned(),
        );
        let status = own.status_message.clone().unwrap_or_else(|| {
            match own.presence {
                Presence::Online => "Online",
                Presence::Idle => "Idle",
                Presence::DoNotDisturb => "Do Not Disturb",
                Presence::Invisible => "Invisible",
            }
            .to_owned()
        });
        let hover = theme.list_hover;
        let dim = theme.foreground.opacity(0.5);
        let control = |id: &'static str, glyph: Icon, color: gpui::Hsla| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::CONTROL)
                .text_color(color)
                .hover(move |el| el.bg(hover))
                .child(icon(glyph, px(16.)))
        };
        let call_panel = super::call_panel(&self.state, cx);
        let audio = state.calls.live_audio();
        // Mute and deafen act on the call we are in; they are shown dimmed
        // outside one.
        let audio_button =
            |id: &'static str,
             on: Icon,
             off: Icon,
             switched_off: Option<bool>,
             tips: [&'static str; 2],
             press: fn(&Entity<AppState>, &mut gpui::App)| {
                let Some(is_off) = switched_off else {
                    return control(id, on, dim);
                };
                let color = if is_off {
                    theme.danger
                } else {
                    theme.foreground
                };
                let state = self.state.clone();
                control(id, if is_off { off } else { on }, color)
                    .cursor_pointer()
                    .tooltip(move |_, cx| Tooltip::text(tips[usize::from(is_off)], cx))
                    .on_click(move |_, _, cx| press(&state, cx))
            };
        let mic = audio_button(
            "footer-mic",
            Icon::Mic,
            Icon::MicMute,
            audio.map(|audio| audio.muted),
            ["Turn off microphone", "Turn on microphone"],
            super::call::press_microphone,
        );
        let sound = audio_button(
            "footer-deafen",
            Icon::Headphone,
            Icon::HeadphoneMute,
            audio.map(|audio| audio.deafened),
            ["Turn Off Sound", "Turn On Sound"],
            super::call::press_sound,
        );
        div().flex_none().p(px(8.)).child(
            v_flex()
                .w_full()
                .rounded(radius::ROW)
                .bg(theme.foreground.opacity(0.05))
                .overflow_hidden()
                .children(call_panel)
                .child(
                    h_flex()
                        .w_full()
                        .h(px(56.))
                        .px(px(8.))
                        .py(px(6.))
                        .gap(px(4.))
                        .child(
                            h_flex()
                                .id("own-status")
                                .flex_1()
                                .min_w_0()
                                .h(px(44.))
                                .pl(px(4.))
                                .pr(px(6.))
                                .gap(px(8.))
                                .rounded(radius::CONTROL)
                                .cursor_pointer()
                                .hover(move |el| el.bg(hover))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_status_menu(window, cx)
                                }))
                                .child(
                                    Avatar::new(user_id.clone())
                                        .seed(user_id.clone())
                                        .image(own_avatar)
                                        .size(px(36.))
                                        .presence(own.presence),
                                )
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(font_size::BODY))
                                                .line_height(px(18.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(own_name),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(font_size::CAPTION))
                                                .line_height(px(16.))
                                                .child(status),
                                        ),
                                ),
                        )
                        .child(mic)
                        .child(sound)
                        .child(
                            control("footer-settings", Icon::Setting, theme.foreground)
                                .cursor_pointer()
                                .tooltip(|_, cx| Tooltip::text("Settings", cx))
                                .on_click(cx.listener(|_, _, window, cx| {
                                    window.dispatch_action(OpenSettings.boxed_clone(), cx);
                                })),
                        ),
                ),
        )
    }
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
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(self.render_list(cx))
            .child(self.render_footer(cx))
            .children(
                self.status_menu
                    .clone()
                    .map(|menu| div().absolute().bottom(px(72.)).left(px(8.)).child(menu)),
            )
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
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        Self { sidebar }
    }
}

impl Render for SpaceRail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.render_rail(cx))
    }
}

/// Mentions are loud (primary colour), plain unread counts are quiet (soft
/// grey): the previous client's one rule for badges.
fn unread_badge(unread: Unread, theme: &Theme) -> impl IntoElement + use<> {
    let (fill, text) = if unread.highlights > 0 {
        (theme.primary, theme.primary_foreground)
    } else {
        (theme.foreground.opacity(0.14), theme.foreground)
    };
    h_flex()
        .h(px(16.))
        .min_w(px(16.))
        .px(px(4.))
        .flex_none()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .text_color(text)
        .text_size(px(font_size::CAPTION2))
        .font_weight(FontWeight::SEMIBOLD)
        .child(unread.notifications.to_string())
}

fn sync_badge(sync: &SyncState, theme: &Theme) -> impl IntoElement {
    let (text, color) = match sync {
        SyncState::Running => return div().into_any_element(),
        SyncState::Idle => ("connecting…", theme.muted_foreground),
        SyncState::Offline => ("offline", theme.warning),
        SyncState::Error(_) => ("error", theme.danger),
    };
    div()
        .text_size(px(font_size::CAPTION))
        .text_color(color)
        .child(text)
        .into_any_element()
}
