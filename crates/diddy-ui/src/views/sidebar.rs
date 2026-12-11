//! Space rail, room list and the account footer.

mod live;
mod lobby;
mod membership;

pub use self::live::SidebarEvent;

use std::cell::Cell;
use std::rc::Rc;

use diddy_core::settings::CallDeviceKind;
use diddy_core::{Presence, RoomSummary, SessionState};
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{
    Anchor, Bounds, Div, ElementId, Entity, FocusHandle, FontWeight, MouseButton, Pixels,
    SharedString, Window, anchored, canvas, deferred, div, point, px,
};

use self::membership::{Menu, SidebarMembership};
use super::call_devices::DevicePicker;
use super::connections::OpenConnections;
use super::room_dialogs::RoomDialogs;
use super::room_menu::RoomMenu;
use super::settings::{OpenDevicesSettings, OpenSettings};
use crate::components::{
    self, Account, Avatar, Button, StatusMenu, StatusMenuEvent, Tooltip, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::list_menu;
use crate::options_rooms_upkeep::OptionsRoomsUpkeep;
use crate::rail::{self, ListEntry, RailSelection, Unread};
use crate::search_model::SearchScope;
use crate::space_auto_join::SpaceAutoJoin;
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
}

impl Sidebar {
    pub fn new(
        dialogs: Entity<RoomDialogs>,
        room_menu: Entity<RoomMenu>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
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
                // Picking a status closes the menu, as in the previous client.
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

    fn render_rail(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let exploring = state.page == Some(Page::Explore);
        // Explore takes the highlight from whatever the list next to it shows.
        let selection = (!exploring).then(|| state.rail.clone());
        let rooms = state.rooms.clone();
        let spaces = state.spaces.clone();
        let inbox_badge = rail::inbox_badge(state.invites.len(), &rooms);
        // Other sessions are counted once the device list (#75) is in.
        let shield = rail::unverified_shield(&state.encryption, 0);

        let home = self.rail_tile(
            "rail-home".into(),
            "Home".into(),
            selection == Some(RailSelection::Home),
            rail_badge(
                rail::unread_for(&RailSelection::Home, &rooms, &spaces),
                &theme,
            ),
            icon(Icon::Home, px(24.))
                .filled(selection == Some(RailSelection::Home))
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_rail(RailSelection::Home, cx));
            }),
        );
        // Always there, right under Home, like the previous client's Inbox
        // (`app/pages/client/sidebar/InboxTab.tsx`).
        let in_inbox = selection == Some(RailSelection::Inbox);
        let inbox = self.rail_tile(
            "rail-inbox".into(),
            "Inbox".into(),
            in_inbox,
            match inbox_badge {
                rail::InboxBadge::None => None,
                rail::InboxBadge::Invites(count) => Some(
                    components::unread_badge(Some(count.to_string().into()), true, &theme)
                        .into_any_element(),
                ),
                rail::InboxBadge::MentionDot => {
                    Some(components::unread_badge(None, true, &theme).into_any_element())
                }
            },
            icon(Icon::Inbox, px(24.))
                .filled(in_inbox)
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.open_inbox(None, cx));
            }),
        );
        let tiles: Vec<_> = rail::top_level_spaces(&spaces)
            .into_iter()
            .map(|space| {
                let target = RailSelection::Space(space.id.clone());
                let for_click = target.clone();
                self.rail_tile(
                    ElementId::Name(format!("rail-{}", space.id).into()),
                    space.name.clone().into(),
                    selection.as_ref() == Some(&target),
                    rail_badge(rail::unread_for(&target, &rooms, &spaces), &theme),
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
                            .update(cx, |state, cx| state.open_rail(target, cx));
                    }),
                )
            })
            .collect();
        let explore = self.rail_tile(
            "rail-explore".into(),
            "Explore public rooms".into(),
            exploring,
            None,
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
            None,
            icon(Icon::Plus, px(24.)).into_any_element(),
            &theme,
            cx.listener(|this, _, window, cx| {
                this.membership
                    .dialogs()
                    .update(cx, |dialogs, cx| dialogs.open_create_space(window, cx));
            }),
        );
        let shield = shield.map(|shield| self.render_shield(shield, &theme, cx));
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
            .child(group().child(home).child(inbox))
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
            // The previous client's sticky part: a separator, then the shield.
            .child(divider())
            .children(shield.map(|shield| group().child(shield)))
            .into_any_element()
    }

    /// Red while this session is unverified, amber with a count for other
    /// sessions; opens Settings on the device list.
    fn render_shield(
        &self,
        shield: rail::UnverifiedShield,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (container, line, glyph) = match shield {
            rail::UnverifiedShield::ThisDevice => {
                (theme.critical_container, theme.critical_line, theme.danger)
            }
            rail::UnverifiedShield::OtherDevices(_) => {
                (theme.warning_container, theme.warning_line, theme.warning)
            }
        };
        let count = match shield {
            rail::UnverifiedShield::OtherDevices(count) => Some(count),
            rail::UnverifiedShield::ThisDevice => None,
        };
        let body = div()
            .relative()
            .size(px(TILE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::ROW)
            .bg(container)
            .border_1()
            .border_color(line)
            .text_color(glyph)
            .child(icon(Icon::ShieldUser, px(24.)))
            .children(count.map(|count| {
                div()
                    .absolute()
                    .top(px(-5.))
                    .right(px(-5.))
                    .min_w(px(18.))
                    .h(px(18.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.warning)
                    .text_color(gpui::black())
                    .text_size(px(font_size::CAPTION2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(count.to_string())
            }));
        self.rail_tile(
            "rail-unverified".into(),
            shield.tooltip().into(),
            false,
            None,
            body.into_any_element(),
            theme,
            cx.listener(|_, _, window, cx| {
                window.dispatch_action(OpenDevicesSettings.boxed_clone(), cx);
            }),
        )
        .into_any_element()
    }

    /// One 42 px button of the space rail, with the selection pill on the left.
    #[allow(clippy::too_many_arguments)]
    fn rail_tile<F: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>(
        &self,
        id: ElementId,
        tooltip: SharedString,
        selected: bool,
        badge: Option<gpui::AnyElement>,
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
                    .children(
                        badge
                            .map(|badge| div().absolute().top(px(-5.)).right(px(-5.)).child(badge)),
                    )
                    .on_click(on_click),
            )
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
                    .text_size(px(font_size::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            )
            .on_click(on_click)
    }

    /// A foldable category of the room list, like the previous client's
    /// `RoomNavCategoryButton`: a 26 px pill over the whole width with a
    /// 16 px chevron at 75 % opacity (full on hover) and the name in sentence
    /// case, 12 px semibold at 75 %. `indent` moves it in for nested
    /// sub-spaces.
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
                            .text_size(px(font_size::CAPTION))
                            .line_height(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            // folds `Text priority="300"`.
                            .text_color(theme.foreground.opacity(0.75))
                            .child(label),
                    )
                    .on_click(on_click),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let selected = rail::highlighted_room(state.selected_room.as_deref(), state.page.as_ref())
            .map(str::to_owned);
        let creating_chat = state.page == Some(Page::CreateChat);
        let searching_home = state.page == Some(Page::MessageSearch(SearchScope::Home));
        let selection = state.rail.clone();
        let rooms = state.rooms.clone();
        let spaces = state.spaces.clone();
        let toggled = state.toggled_categories(cx);
        let call_room = state.calls.active_room().map(str::to_owned);
        let title = rail::title(&selection, &spaces).to_owned();

        let page = state.page.clone();
        let invite_count = state.invites.len();

        let kept = rail::Kept {
            selected: selected.as_deref(),
            call: call_room.as_deref(),
        };
        let entries = rail::room_list(&selection, &rooms, &spaces, &toggled, kept);
        let in_inbox = selection == RailSelection::Inbox;
        let empty_state = rail::empty_list(&selection, &rooms, &spaces);
        let in_home = selection == RailSelection::Home && empty_state.is_none();
        let rooms_folded = rail::is_folded(&toggled, rail::HOME_ROOMS);
        let favourites_folded = rail::is_folded(&toggled, rail::HOME_FAVOURITES);
        let shows_favourites = in_home && rail::shows_home_favourites(&rooms);
        let favourites = if shows_favourites {
            rail::home_favourites(&rooms, favourites_folded, kept)
        } else {
            Vec::new()
        };
        let shows_rooms = rail::shows_home_rooms(&rooms, &spaces);
        let direct_folded = rail::is_folded(&toggled, rail::HOME_DIRECT);
        // "Direct Messages in Spaces": the direct chats below a space's rooms.
        let space_direct_category = match &selection {
            RailSelection::Space(id) => rail::space_direct_category(id),
            _ => String::new(),
        };
        let space_direct_folded = rail::is_folded(&toggled, &space_direct_category);
        let space_direct = rail::space_direct_messages(
            &selection,
            &rooms,
            crate::settings::current(cx).direct_messages_in_spaces,
            space_direct_folded,
            kept,
        );
        let direct = if in_home && rail::shows_home_direct(&rooms) {
            Some(rail::home_direct_messages(&rooms, direct_folded, kept))
        } else {
            None
        };
        let empty = (entries.is_empty()
            && space_direct.is_none()
            && !in_inbox
            && empty_state.is_none()
            && (!in_home || (shows_rooms && !rooms_folded)))
            .then(|| {
                div()
                    .p_2()
                    .text_size(px(font_size::BODY))
                    .text_color(theme.muted_foreground)
                    .child("No rooms here.")
            });
        let empty_state = empty_state.map(|kind| self.render_empty_state(kind, &theme, cx));
        let inbox_nav =
            in_inbox.then(|| self.render_inbox_nav(page.as_ref(), invite_count, &theme, cx));
        let membership_rows = match selection {
            RailSelection::Home => self.render_left_rooms(cx),
            _ => Vec::new(),
        };
        let root = match &selection {
            RailSelection::Space(id) => id.as_str(),
            _ => "",
        };
        let has_entries = !entries.is_empty();
        let rows: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| match entry {
                ListEntry::Room { room } => {
                    let active = selected.as_deref() == Some(room.id.as_str());
                    self.render_room_item(room, active, cx).into_any_element()
                }
                // As in the previous client, a category below another one is
                // set 16 px apart from it.
                ListEntry::Header {
                    space,
                    category,
                    collapsed,
                } => v_flex()
                    .flex_none()
                    .when(index > 0, |el| el.pt(px(16.)))
                    .child(self.render_space_header(
                        rail::category_title(space, root),
                        category,
                        *collapsed,
                        &theme,
                        cx,
                    ))
                    .into_any_element(),
            })
            .collect();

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
                    false,
                    &theme,
                    move |_, window, cx| {
                        dialogs.update(cx, |dialogs, cx| dialogs.open_create(window, cx))
                    },
                ))
                .child(self.nav_row(
                    "home-join",
                    Icon::Link,
                    "Join with Address",
                    false,
                    &theme,
                    move |_, window, cx| {
                        join_dialogs.update(cx, |dialogs, cx| dialogs.open_join(window, cx))
                    },
                ))
                .child(self.nav_row(
                    "home-new-message",
                    Icon::Mention,
                    "New Message",
                    creating_chat,
                    &theme,
                    cx.listener(|this, _, _, cx| this.open_create_chat(cx)),
                ))
                .child(self.nav_row(
                    "home-search",
                    Icon::Search,
                    "Message Search",
                    searching_home,
                    &theme,
                    cx.listener(|this, _, _, cx| {
                        let page = Page::MessageSearch(SearchScope::Home);
                        this.state.update(cx, |state, cx| state.open_page(page, cx));
                    }),
                ))
                .child(div().h(px(12.)).flex_none())
                .when(shows_favourites, |el| {
                    el.child(self.category_header(
                        "home-favourites".into(),
                        "Favourites".into(),
                        favourites_folded,
                        0.,
                        &theme,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_category(rail::HOME_FAVOURITES, cx)
                        }),
                    ))
                    .children(favourites.iter().map(|room| {
                        let active = selected.as_deref() == Some(room.id.as_str());
                        self.render_room_item(room, active, cx)
                    }))
                })
                .when(shows_rooms, |el| {
                    el.child(self.category_header(
                        "home-rooms".into(),
                        "Rooms".into(),
                        rooms_folded,
                        0.,
                        &theme,
                        cx.listener(|this, _, _, cx| this.toggle_category(rail::HOME_ROOMS, cx)),
                    ))
                })
        });

        // Home's "Direct Messages" come after "Rooms". As in the previous
        // client, a category below another one is set 16 px apart from it.
        let direct_section = direct.map(|direct| {
            v_flex()
                .flex_none()
                .when(shows_rooms || shows_favourites, |el| el.pt(px(16.)))
                .child(self.category_header(
                    "home-direct".into(),
                    "Direct Messages".into(),
                    direct_folded,
                    0.,
                    &theme,
                    cx.listener(|this, _, _, cx| this.toggle_category(rail::HOME_DIRECT, cx)),
                ))
                .children(direct.into_iter().map(|room| {
                    let active = selected.as_deref() == Some(room.id.as_str());
                    self.render_room_item(room, active, cx)
                }))
        });

        let space_direct_section = space_direct.map(|direct| {
            let toggle = space_direct_category.clone();
            v_flex()
                .flex_none()
                .when(has_entries, |el| el.pt(px(16.)))
                .child(self.category_header(
                    "space-direct".into(),
                    "Direct Messages".into(),
                    space_direct_folded,
                    0.,
                    &theme,
                    cx.listener(move |this, _, _, cx| this.toggle_category(&toggle, cx)),
                ))
                .children(direct.into_iter().map(|room| {
                    let active = selected.as_deref() == Some(room.id.as_str());
                    self.render_room_item(room, active, cx)
                }))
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
            .child(
                v_flex()
                    .id("room-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pt(px(8.))
                    .gap(px(0.))
                    .children(empty_state)
                    .children(inbox_nav)
                    .children(home_actions)
                    .children(space_actions)
                    .children(empty)
                    .children(rows)
                    .children(direct_section)
                    .children(space_direct_section)
                    .children(membership_rows),
            )
    }

    /// The Inbox's rows: Notifications, Invites and Saved, the open page
    /// selected, as in the previous client (`app/pages/client/inbox/Inbox.tsx`).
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
                .text_size(px(font_size::BODY))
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

    /// The previous client's "No Rooms" page (`HomeEmpty` and
    /// `NavEmptyLayout`): a centred icon, title and line, and the buttons
    /// that get the user started.
    fn render_empty_state(
        &self,
        kind: rail::EmptyList,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (glyph, title, line) = match kind {
            rail::EmptyList::Home => (Icon::Hash, "No Rooms", "You do not have any rooms yet."),
        };
        let buttons = match kind {
            rail::EmptyList::Home => {
                let dialogs = self.membership.dialogs();
                vec![
                    Button::new("empty-create-room", "Create Room")
                        .secondary()
                        .on_click(move |_, window, cx| {
                            dialogs.update(cx, |dialogs, cx| dialogs.open_create(window, cx))
                        })
                        .into_any_element(),
                    Button::new("empty-explore", "Explore Community Rooms")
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
                            .text_size(px(font_size::CALLOUT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_center()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(font_size::BODY))
                            .text_center()
                            .child(line),
                    ),
            )
            .child(v_flex().gap(px(8.)).children(buttons))
    }

    /// A category of a space's room list: its own rooms or a sub-space, all
    /// at the same level like the previous client.
    fn render_space_header(
        &self,
        title: &str,
        category: &str,
        collapsed: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let toggle = category.to_owned();
        self.category_header(
            format!("space-{category}").into(),
            SharedString::from(title.to_owned()),
            collapsed,
            0.,
            theme,
            cx.listener(move |this, _, _, cx| this.toggle_category(&toggle, cx)),
        )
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
        // Like the previous client, hovering a row or opening its menu swaps
        // its badges and bell for the "⋮" button.
        let options = menu_open || self.hovered_room.as_deref() == Some(room.id.as_str());
        let hovered_id = room.id.clone();
        let hover = theme.list_hover;
        // Unread rooms are set in semibold, like the previous client.
        let weight = if unread.notifications > 0 {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        };
        // The DM partner's nameplate behind the row.
        let plate = room
            .dm_user_id
            .as_ref()
            .filter(|_| room.is_direct)
            .and_then(|user_id| {
                self.state
                    .update(cx, |state, cx| state.ensure_profile(user_id, cx));
                super::profile_decor::nameplate_of(self.state.read(cx).profile(user_id), cx)
            })
            .map(|plate| {
                super::profile_decor::nameplate_backdrop(&plate, theme.sidebar, radius::ROW, cx)
            });
        let leading = if room.is_direct {
            let seed = room.dm_user_id.clone().unwrap_or_else(|| room.id.clone());
            // The partner's presence, ringed in the room list's tone (the
            // avatar's default ring), like the previous client.
            let presence = room
                .dm_user_id
                .as_ref()
                .and_then(|user_id| self.state.read(cx).presences.get(user_id))
                .map(|presence| presence.state);
            let avatar = Avatar::new(title.clone())
                .seed(seed)
                .image(room.avatar_url.clone())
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
                if *hovered {
                    this.hovered_room = Some(hovered_id.clone());
                } else if this.hovered_room.as_ref() == Some(&hovered_id) {
                    this.hovered_room = None;
                }
                cx.notify();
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

    /// The user panel: avatar with name and status, then the call controls and
    /// the settings button, as in the previous client
    /// (`app/components/user-panel/UserPanel.tsx`).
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
        // 26 px like the previous client's buttons, so the name keeps its
        // room while the device chevrons show.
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
        let audio = state.calls.live_audio();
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
                        .tooltip(move |_, cx| Tooltip::text(tips.idle, cx));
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
                    .tooltip(move |_, cx| Tooltip::text(tip, cx))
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
                                        // 6 px in the previous client, whose Inter 4 is about
                                        // 2 px narrower on a name than the bundled Inter.
                                        .pr(px(3.))
                                        .gap(px(8.))
                                        .rounded(radius::CONTROL)
                                        .cursor_pointer()
                                        .when(menu_open, |el| el.bg(hover))
                                        .hover(move |el| el.bg(hover))
                                        .tooltip(|_, cx| Tooltip::text("Account and status", cx))
                                        .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                                            this.over_menu_button = *hovered;
                                        }))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_status_menu(window, cx)
                                        }))
                                        .child(
                                            Avatar::new(own_name.clone())
                                                .seed(user_id.clone())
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
                                        .tooltip(|_, cx| Tooltip::text("User settings", cx))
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

/// The previous client's wording (`common.userPanel.*`).
const MIC_TIPS: AudioTips = AudioTips {
    idle: "Join a call to use the microphone",
    on: "Mute microphone",
    off: "Unmute microphone",
};
const SOUND_TIPS: AudioTips = AudioTips {
    idle: "Join a call to use the headphones",
    on: "Deafen",
    off: "Undeafen",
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

/// Someone types in a room that is not open: the previous client's small
/// outlined pill with three still dots (folds `Badge` 300, `TypingIndicator`
/// 300 without animation).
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

/// The badge of a rail tile that sums rooms, if any of them is unread.
fn rail_badge(unread: Unread, theme: &Theme) -> Option<gpui::AnyElement> {
    (!unread.is_empty()).then(|| room_badge(unread, theme).into_any_element())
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
    let count = unread.notifications.to_string();
    components::unread_badge(Some(count.into()), unread.highlights > 0, theme)
}
