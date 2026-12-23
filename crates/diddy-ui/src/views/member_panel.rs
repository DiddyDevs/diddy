use std::collections::HashSet;
use std::rc::Rc;

use diddy_core::{
    Core, CoreEvent, MemberRole, MemberSort, MemberSummary, Membership, RoomMembers, UserRef,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Entity, EventEmitter, Focusable as _, FontWeight, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, StyleRefinement,
    UniformListScrollHandle, WeakEntity, Window, div, px, uniform_list,
};

use super::user_menu::user_menu;
use crate::components::{
    Avatar, Button, ContextMenu, InputEvent, Spinner, TextInput, Tooltip, h_flex, icon, icon_20,
    v_flex,
};
use crate::icons::Icon;
use crate::membership_model::{
    MemberList, MemberQuery, MemberRow, MemberSearchIndex, compact_count, filter_title,
    member_badge, member_result_label, member_rows_indexed, member_search_visible,
    no_members_label, sort_title,
};
use crate::profile_model::shown_presence;
use crate::sender_model::sender_color;
use crate::settings as prefs;
use crate::state::{AppState, StateChange, member_online};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

pub(super) const PANEL_WIDTH: Pixels = px(280.);
/// Same as the room header, so the two hairlines line up.
const HEADER_HEIGHT: Pixels = px(54.);
/// Headers and members share it: the list is virtualised with uniform rows.
const ROW_HEIGHT: Pixels = px(36.);
/// folds `Avatar size="200"`.
const AVATAR_SIZE: Pixels = px(24.);

pub enum MemberPanelEvent {
    Close,
    Invite,
    /// A member was clicked, or "Profile" chosen in their menu; their profile
    /// card opens.
    MemberClicked(UserRef),
}

/// The open menu of the drawer, where it was opened.
enum Menu {
    Filter(Point<Pixels>),
    Sort(Point<Pixels>),
    User(Point<Pixels>, UserRef),
}

/// The panel as a cached view: typing in the composer redraws the workspace
/// but reuses the members until the panel notifies (#559). It notifies on
/// every app state change, which holds presence and profiles.
pub fn cached(panel: &Entity<MemberPanel>) -> impl IntoElement {
    panel.clone().cached(
        StyleRefinement::default()
            .w(PANEL_WIDTH)
            .h_full()
            .flex_none(),
    )
}

pub struct MemberPanel {
    core: Core,
    state: Entity<AppState>,
    room_id: String,
    search: Entity<TextInput>,
    /// `None` while loading.
    members: Option<Rc<RoomMembers>>,
    /// Precomputed lowercase name and user-ID keys for `members`.
    search_index: MemberSearchIndex,
    /// Cached joined count from `members`, avoiding a full scan per render.
    joined_count: Option<u64>,
    /// Whether historic left/kicked/banned members have been requested for
    /// this room yet.
    include_historic: bool,
    /// Waiting for the upgraded historic member list after switching filter.
    loading_historic: bool,
    /// Which memberships the list shows; back to "Joined" for every room.
    filter: Membership,
    /// What the list shows, with section headers.
    list: Rc<MemberList>,
    /// Who is online, by member, as the list was last grouped; to notice
    /// when somebody comes or goes.
    presence: Vec<Option<bool>>,
    presence_generation: u64,
    /// IDs of the members typing right now.
    typing: Rc<HashSet<String>>,
    /// The member whose profile card is open.
    selected: Option<String>,
    menu: Option<Menu>,
    error: Option<SharedString>,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<MemberPanelEvent> for MemberPanel {}

impl Drop for MemberPanel {
    fn drop(&mut self) {
        self.core.close_members(&self.room_id);
    }
}

impl MemberPanel {
    pub fn new(room_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let core = state.read(cx).core().clone();
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| match event {
            CoreEvent::Members { room_id, result } if *room_id == this.room_id => {
                this.apply(result, cx)
            }
            CoreEvent::Typing {
                room_id, user_ids, ..
            } if *room_id == this.room_id => {
                this.typing = Rc::new(user_ids.iter().cloned().collect());
                cx.notify();
            }
            _ => {}
        })
        .detach();
        cx.observe(&state, |this, _, cx| {
            this.regroup(cx);
            cx.notify();
        })
        .detach();
        // Presence moves members between their group and "Offline"; badges
        // and names follow presence and profiles.
        cx.subscribe(&state, |this, _, change: &StateChange, cx| match change {
            StateChange::Presence(_) => {
                this.regroup(cx);
                cx.notify();
            }
            StateChange::Profile(_) => cx.notify(),
            StateChange::RoomTyping | StateChange::Toasts => {}
        })
        .detach();
        // The sort order is a setting.
        cx.observe(&prefs::store(cx), |this, _, cx| this.rebuild_rows(cx))
            .detach();

        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Type name..."))
                .bare(true)
                .text_size(font_size::BODY)
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.rebuild_rows(cx);
                this.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            }
        })
        .detach();

        core.open_members(room_id.clone());
        Self {
            core,
            state,
            room_id,
            search,
            members: None,
            search_index: MemberSearchIndex::default(),
            joined_count: None,
            include_historic: false,
            loading_historic: false,
            filter: Membership::Joined,
            list: Rc::default(),
            presence: Vec::new(),
            presence_generation: 0,
            typing: Rc::default(),
            selected: None,
            menu: None,
            error: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// Highlights the member whose profile card is open.
    pub fn set_open_profile(&mut self, user_id: Option<String>, cx: &mut Context<Self>) {
        if self.selected != user_id {
            self.selected = user_id;
            cx.notify();
        }
    }

    /// The profile card of `user_id` closed. A later card for somebody else
    /// keeps its highlight.
    pub fn profile_closed(&mut self, user_id: &str, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(user_id) {
            self.set_open_profile(None, cx);
        }
    }

    /// Asks for the member list again after it failed to load.
    fn retry(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        if self.include_historic {
            self.core.open_all_members(self.room_id.clone());
        } else {
            self.core.open_members(self.room_id.clone());
        }
        cx.notify();
    }

    fn apply(&mut self, result: &Result<RoomMembers, String>, cx: &mut Context<Self>) {
        self.loading_historic = false;
        match result {
            Ok(members) => {
                self.search_index = MemberSearchIndex::build(&members.members);
                self.joined_count = Some(
                    members
                        .members
                        .iter()
                        .filter(|m| m.membership == Membership::Joined)
                        .count() as u64,
                );
                self.members = Some(Rc::new(members.clone()));
                self.error = None;
                self.refresh_presence(cx);
                self.rebuild_rows(cx);
            }
            Err(error) => self.error = Some(error.clone().into()),
        }
        cx.notify();
    }

    /// Whether somebody is online, for grouping: `None` while unknown. The
    /// user counts as offline only while invisible.
    fn present(state: &AppState, user_id: &str) -> Option<bool> {
        if state.own_user_id() == Some(user_id) {
            return Some(member_online(state.own_presence.presence));
        }
        state
            .presences
            .get(user_id)
            .map(|presence| member_online(presence.state))
    }

    /// Reuse the snapshot and report whether someone moved between groups.
    fn refresh_presence(&mut self, cx: &App) -> bool {
        let state = self.state.read(cx);
        self.presence_generation = state.presence_generation;
        let Some(list) = &self.members else {
            return false;
        };
        self.presence.resize(list.members.len(), None);
        let mut changed = false;
        for (previous, member) in self.presence.iter_mut().zip(&list.members) {
            let current = Self::present(state, &member.user_id);
            changed |= *previous != current;
            *previous = current;
        }
        changed
    }

    /// Moves members between the groups after somebody came or went.
    fn regroup(&mut self, cx: &mut Context<Self>) {
        if self.presence_generation != self.state.read(cx).presence_generation
            && self.refresh_presence(cx)
        {
            self.rebuild_rows(cx);
        }
    }

    fn sort(cx: &App) -> MemberSort {
        prefs::store(cx).read(cx).settings().member_sort
    }

    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let Some(list) = self.members.clone() else {
            return;
        };
        let state = self.state.read(cx);
        let query = MemberQuery {
            filter: self.filter,
            sort: Self::sort(cx),
            search: self.search.read(cx).value(),
            own_user_id: state.own_user_id(),
        };
        let present = |user_id: &str| Self::present(state, user_id);
        self.list = Rc::new(member_rows_indexed(
            &list.members,
            &self.search_index,
            &list.power_tags,
            &query,
            present,
        ));
        cx.notify();
    }

    fn set_filter(&mut self, filter: Membership, cx: &mut Context<Self>) {
        self.filter = filter;
        let needs_historic = matches!(
            filter,
            Membership::Left | Membership::Kicked | Membership::Banned
        );
        if needs_historic && !self.include_historic {
            self.include_historic = true;
            self.loading_historic = true;
            self.core.open_all_members(self.room_id.clone());
        }
        self.rebuild_rows(cx);
        self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
    }

    fn open_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = Some(menu);
        cx.notify();
    }

    /// The filter, sort or person menu, while one is open.
    fn render_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let view = cx.weak_entity();
        let close = {
            let view = view.clone();
            move |_: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                })
                .ok();
            }
        };
        Some(match self.menu.as_ref()? {
            Menu::Filter(position) => Membership::ALL.into_iter().fold(
                ContextMenu::new(*position, close).align_end(),
                |menu, filter| {
                    let view = view.clone();
                    menu.item(filter.label(), None, false, move |_, _, cx| {
                        view.update(cx, |this, cx| this.set_filter(filter, cx)).ok();
                    })
                    .checked(filter == self.filter)
                },
            ),
            Menu::Sort(position) => {
                let current = Self::sort(cx);
                MemberSort::ALL.into_iter().fold(
                    ContextMenu::new(*position, close).align_end(),
                    |menu, sort| {
                        menu.item(sort.label(), None, false, move |_, _, cx| {
                            prefs::edit(cx, |settings| settings.member_sort = sort);
                        })
                        .checked(sort == current)
                    },
                )
            }
            Menu::User(position, user) => {
                let profile_user = user.clone();
                user_menu(
                    *position,
                    user.clone(),
                    None,
                    cx,
                    move |_, cx| {
                        let user = profile_user.clone();
                        view.update(cx, |_, cx| cx.emit(MemberPanelEvent::MemberClicked(user)))
                            .ok();
                    },
                    close,
                )
            }
        })
    }

    fn render_list(&self, members: Rc<RoomMembers>, cx: &mut Context<Self>) -> AnyElement {
        let list = self.list.clone();
        let state = self.state.clone();
        let typing = self.typing.clone();
        let selected = self.selected.clone();
        let panel = cx.weak_entity();
        uniform_list("member-list", list.rows.len(), move |range, _, cx| {
            let theme = cx.theme().clone();
            range
                .map(|ix| match &list.rows[ix] {
                    MemberRow::Header { label, count } => h_flex()
                        .h(ROW_HEIGHT)
                        .px(px(8.))
                        .items_end()
                        .pb(px(4.))
                        .text_size(fs(font_size::CAPTION2))
                        .line_height(fs(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .opacity(0.6)
                        .child(MemberRow::header_text(label, *count))
                        .into_any_element(),
                    MemberRow::Member { index, offline } => {
                        let member = &members.members[*index];
                        let row = RowData {
                            index: *index,
                            offline: *offline,
                            typing: typing.contains(&member.user_id),
                            selected: selected.as_deref() == Some(member.user_id.as_str()),
                        };
                        render_member(member, row, &state, &panel, &theme, cx)
                    }
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .flex_1()
        .px(px(8.))
        .into_any_element()
    }

    /// Joined members for the header count: the loaded list, or the room's
    /// own count until it arrives.
    fn joined_count(&self, cx: &App) -> u64 {
        match self.joined_count {
            Some(count) => count,
            None => self
                .state
                .read(cx)
                .rooms
                .iter()
                .find(|room| room.id == self.room_id)
                .map_or(0, |room| room.member_count),
        }
    }

    fn render_search(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let typed = !self.search.read(cx).value().is_empty();
        let chip = typed.then(|| {
            let found = self.list.matched;
            let (bg, fg) = if found > 0 {
                (theme.success_container, theme.success_on_container)
            } else {
                (theme.critical_container, theme.critical_on_container)
            };
            h_flex()
                .id("member-search-clear")
                .flex_none()
                .h(px(24.))
                .px(px(8.))
                .gap(px(4.))
                .rounded_full()
                .bg(bg)
                .text_color(fg)
                .text_size(fs(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .child(member_result_label(found))
                .child(icon(Icon::Cross, px(12.)).color(fg))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.search
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.search.focus_handle(cx).focus(window, cx);
                    this.rebuild_rows(cx);
                }))
        });
        h_flex()
            .h(px(40.))
            .mx(px(8.))
            .mt(px(8.))
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(8.))
            .flex_none()
            .overflow_hidden()
            .rounded(radius::CONTROL)
            .bg(theme.surface_variant)
            .child(icon(Icon::Search, px(12.)).color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .children(chip)
    }
}

/// A quiet 36 px icon button of the header, as in the room header; drawn
/// pressed while its menu is open or its choice is not the default.
fn header_button(
    id: &'static str,
    glyph: Icon,
    tooltip: impl Into<SharedString>,
    pressed: bool,
    theme: &Theme,
) -> Stateful<gpui::Div> {
    let hover = theme.list_hover;
    let tooltip = tooltip.into();
    div()
        .id(id)
        .size(px(36.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .when(pressed, |el| el.bg(theme.list_active))
        .hover(move |el| el.bg(hover))
        .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
        .child(icon_20(glyph))
}

struct RowData {
    index: usize,
    offline: bool,
    typing: bool,
    selected: bool,
}

fn render_member(
    member: &MemberSummary,
    row: RowData,
    state: &Entity<AppState>,
    panel: &WeakEntity<MemberPanel>,
    theme: &Theme,
    cx: &mut App,
) -> AnyElement {
    state.update(cx, |state, cx| state.ensure_profile(&member.user_id, cx));
    let state = state.read(cx);
    let profile = state.profile(&member.user_id);
    let status = profile
        .and_then(|p| p.diddy.as_ref())
        .and_then(|d| d.status);
    let known = state.presences.get(&member.user_id).map(|p| p.state);
    let matrix = if state.own_user_id() == Some(member.user_id.as_str()) {
        known.or(Some(state.own_presence.presence))
    } else {
        known
    };
    // The drawer shows the Diddy name style only, not the tag colour.
    let color =
        sender_color(&member.user_id, profile, None, false, theme).unwrap_or(theme.foreground);
    let name_style = super::styled_name::name_style_of(profile, cx);
    let plate = super::profile_decor::nameplate_of(profile, cx);
    let name = member.name().to_owned();
    let avatar = Avatar::new(name.clone())
        .seed(member.user_id.clone())
        .place(crate::avatar_motion_model::AvatarPlace::MemberList)
        .image(member.avatar_url.clone())
        .size(AVATAR_SIZE);
    let avatar = match member_badge(shown_presence(matrix, status)) {
        Some(presence) => avatar.presence(presence),
        None => avatar,
    };
    let user = UserRef {
        id: member.user_id.clone(),
        name: name.clone(),
        avatar_url: member.avatar_url.clone(),
    };
    let menu_user = user.clone();
    let (open, menu) = (panel.clone(), panel.clone());
    let (hover, active) = (theme.list_hover, theme.list_active);
    let dimmed = row.offline && !row.selected;
    h_flex()
        .id(("member", row.index))
        .h(ROW_HEIGHT)
        .w_full()
        .px(px(8.))
        .gap(px(8.))
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .when(row.selected, |el| el.bg(active))
        .when(dimmed, |el| el.opacity(0.5))
        .hover(move |el| el.bg(if row.selected { active } else { hover }).opacity(1.))
        .when(plate.is_some(), |el| el.relative().overflow_hidden())
        .children(plate.map(|plate| {
            super::profile_decor::nameplate_backdrop(
                &plate,
                theme.sidebar,
                radius::CONTROL,
                panel.entity_id(),
                cx,
            )
        }))
        .child(avatar)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(fs(font_size::BODY))
                        .line_height(fs(18.))
                        .text_color(color)
                        .child(super::styled_name::styled_name(
                            name,
                            &name_style,
                            Some(color),
                        )),
                )
                .when(member.bot, |el| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::CAPTION2))
                            .line_height(fs(13.))
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::t!("Bot")),
                    )
                }),
        )
        .when(row.typing, |el| el.child(typing_badge(theme)))
        .when(member.role() == MemberRole::Admin, |el| {
            el.child(
                icon(Icon::ShieldUser, px(16.))
                    .filled(true)
                    .color(theme.warning),
            )
        })
        .on_click(move |_, _, cx| {
            let user = user.clone();
            open.update(cx, |_, cx| cx.emit(MemberPanelEvent::MemberClicked(user)))
                .ok();
        })
        .on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, _, cx| {
            let user = menu_user.clone();
            menu.update(cx, |this, cx| {
                this.open_menu(Menu::User(event.position, user), cx)
            })
            .ok();
        })
        .into_any_element()
}

/// Three dots in a pill: the member is typing.
fn typing_badge(theme: &Theme) -> impl IntoElement {
    let dot = || {
        div()
            .size(px(4.))
            .rounded_full()
            .bg(theme.foreground.opacity(0.6))
    };
    h_flex()
        .flex_none()
        .h(px(16.))
        .px(px(5.))
        .gap(px(2.))
        .rounded_full()
        .bg(theme.secondary)
        .border_1()
        .border_color(theme.secondary_line)
        .child(dot())
        .child(dot())
        .child(dot())
}

impl Render for MemberPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let can_invite = self.members.as_ref().is_some_and(|list| list.can_invite);
        let incomplete = self.members.as_ref().is_some_and(|list| list.incomplete);
        let joined = self.joined_count(cx);
        let query = self.search.read(cx).value().to_owned();
        let show_search = member_search_visible(joined, &query);
        let note = |text: SharedString| {
            div()
                .px_3()
                .py_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body = match &self.members {
            _ if self.loading_historic && self.error.is_none() => h_flex()
                .p_4()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            Some(_) if self.list.matched == 0 && query.is_empty() => div()
                .p(px(12.))
                .text_center()
                .text_size(fs(font_size::BODY))
                .child(no_members_label(self.filter))
                .into_any_element(),
            // The search chip already says "No Results".
            Some(_) if self.list.rows.is_empty() => div().into_any_element(),
            Some(members) => self.render_list(members.clone(), cx),
            None if self.error.is_none() => h_flex()
                .p_4()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            None => div().into_any_element(),
        };
        let title_tooltip =
            SharedString::from(diddy_i18n::t!("{{joined}} Members", joined = joined));
        let search = show_search.then(|| self.render_search(&theme, cx));
        let filter_open = matches!(self.menu, Some(Menu::Filter(_)));
        let sort_open = matches!(self.menu, Some(Menu::Sort(_)));
        let sort = Self::sort(cx);

        v_flex()
            .w(PANEL_WIDTH)
            .h_full()
            .flex_none()
            // Rightmost child of the card: its fill must follow the card's corner.
            .rounded_r(radius::CARD_INNER)
            .bg(theme.side_panel)
            .child(
                h_flex()
                    .h(HEADER_HEIGHT)
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .id("member-title")
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .text_size(fs(font_size::CALLOUT))
                            .line_height(fs(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .tooltip(move |_, cx| Tooltip::text(title_tooltip.clone(), cx))
                            .child(diddy_i18n::t!("Members"))
                            .child(
                                div()
                                    .font_weight(FontWeight::NORMAL)
                                    .opacity(0.6)
                                    .child(compact_count(joined)),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap(px(4.))
                            .child(
                                header_button(
                                    "member-filter",
                                    Icon::Filter,
                                    filter_title(self.filter),
                                    filter_open || self.filter != Membership::Joined,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    |this, event: &ClickEvent, _, cx| {
                                        this.open_menu(Menu::Filter(event.position()), cx)
                                    },
                                )),
                            )
                            .child(
                                header_button(
                                    "member-sort",
                                    Icon::Sort,
                                    sort_title(sort),
                                    sort_open,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    |this, event: &ClickEvent, _, cx| {
                                        this.open_menu(Menu::Sort(event.position()), cx)
                                    },
                                )),
                            )
                            .when(can_invite, |el| {
                                el.child(
                                    header_button(
                                        "member-invite",
                                        Icon::UserPlus,
                                        diddy_i18n::t!("Invite"),
                                        false,
                                        &theme,
                                    )
                                    .on_click(
                                        cx.listener(|_, _, _, cx| {
                                            cx.emit(MemberPanelEvent::Invite)
                                        }),
                                    ),
                                )
                            })
                            .child(
                                header_button(
                                    "member-close",
                                    Icon::Cross,
                                    diddy_i18n::t!("Close"),
                                    false,
                                    &theme,
                                )
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(MemberPanelEvent::Close)),
                                ),
                            ),
                    ),
            )
            .children(search)
            .children(self.error.clone().map(|error| {
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_start()
                    .child(div().text_sm().text_color(theme.danger).child(error))
                    .child(
                        Button::new("member-retry", diddy_i18n::t!("Retry"))
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    )
            }))
            .children(incomplete.then(|| {
                note(
                    diddy_i18n::t!("The server could not be reached; this list may be incomplete.")
                        .into(),
                )
            }))
            .child(div().h(px(8.)).flex_none())
            .child(body)
            .children(self.render_menu(cx))
    }
}
