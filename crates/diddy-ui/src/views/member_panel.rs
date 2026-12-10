//! The members drawer on the right of a room, like the previous client's: the
//! members grouped by power tag with bots and offline members last, a filter
//! by membership, a sort order, a search field in bigger rooms and a
//! right-click menu per person.

use std::collections::HashSet;
use std::rc::Rc;

use diddy_core::{
    Core, CoreEvent, MemberRole, MemberSort, MemberSummary, Membership, Presence, RoomMembers,
    UserRef,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Entity, EventEmitter, Focusable as _, FontWeight, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, UniformListScrollHandle, WeakEntity,
    Window, div, px, uniform_list,
};

use crate::components::{
    Avatar, ContextMenu, InputEvent, Spinner, TextInput, Tooltip, h_flex, icon, icon_20, v_flex,
};
use crate::icons::Icon;
use crate::membership_model::{
    MemberList, MemberQuery, MemberRow, compact_count, filter_title, member_badge, member_rows,
    no_members_label, search_results_label, shows_member_search, sort_title,
};
use crate::profile_model::{name_color, shown_presence};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};
use crate::views::user_menu::user_menu;

const PANEL_WIDTH: Pixels = px(280.);
/// Headers and members share it: the list is virtualised with uniform rows.
const ROW_HEIGHT: Pixels = px(36.);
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

pub struct MemberPanel {
    core: Core,
    state: Entity<AppState>,
    room_id: String,
    search: Entity<TextInput>,
    /// `None` while loading.
    members: Option<Rc<RoomMembers>>,
    filter: Membership,
    /// What the list shows, with section headers.
    list: Rc<MemberList>,
    /// Who is online, by member, as the list was last grouped; to notice
    /// when somebody comes or goes.
    presence: Vec<Option<bool>>,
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
        // Presence moves members between their group and "Offline"; avatars
        // and names follow profiles.
        cx.observe(&state, |this, _, cx| {
            if this.presence_changed(cx) {
                this.rebuild_rows(cx);
            }
            cx.notify();
        })
        .detach();
        // The sort order is a setting.
        cx.observe(&prefs::store(cx), |this, _, cx| this.rebuild_rows(cx))
            .detach();

        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Type name...")
                .bare(true)
        });
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.rebuild_rows(cx);
                    this.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                }
                InputEvent::PressEscape => this.clear_search(window, cx),
                _ => {}
            },
        )
        .detach();

        core.open_members(room_id.clone());
        Self {
            core,
            state,
            room_id,
            search,
            members: None,
            filter: Membership::Joined,
            list: Rc::default(),
            presence: Vec::new(),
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

    fn apply(&mut self, result: &Result<RoomMembers, String>, cx: &mut Context<Self>) {
        match result {
            Ok(members) => {
                self.members = Some(Rc::new(members.clone()));
                self.error = None;
                self.presence = self.current_presence(cx);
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
            return Some(state.own_presence.presence != Presence::Invisible);
        }
        state
            .presences
            .get(user_id)
            .map(|presence| presence.state != Presence::Invisible)
    }

    fn current_presence(&self, cx: &App) -> Vec<Option<bool>> {
        let state = self.state.read(cx);
        self.members.as_ref().map_or_else(Vec::new, |list| {
            list.members
                .iter()
                .map(|member| Self::present(state, &member.user_id))
                .collect()
        })
    }

    /// Updates the remembered presence; true if it changed.
    fn presence_changed(&mut self, cx: &App) -> bool {
        let current = self.current_presence(cx);
        if current == self.presence {
            return false;
        }
        self.presence = current;
        true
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
        self.list = Rc::new(member_rows(
            &list.members,
            &list.power_tags,
            &query,
            present,
        ));
        cx.notify();
    }

    fn set_filter(&mut self, filter: Membership, cx: &mut Context<Self>) {
        self.filter = filter;
        self.rebuild_rows(cx);
        self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.rebuild_rows(cx);
    }

    fn open_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = Some(menu);
        cx.notify();
    }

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
        let check = |on: bool| on.then(|| SharedString::from("✓"));
        Some(match self.menu.as_ref()? {
            Menu::Filter(position) => Membership::ALL.into_iter().fold(
                ContextMenu::new(*position, close),
                |menu, filter| {
                    let view = view.clone();
                    menu.item(
                        filter.label(),
                        check(filter == self.filter),
                        false,
                        move |_, _, cx| {
                            view.update(cx, |this, cx| this.set_filter(filter, cx)).ok();
                        },
                    )
                },
            ),
            Menu::Sort(position) => {
                let current = Self::sort(cx);
                MemberSort::ALL.into_iter().fold(
                    ContextMenu::new(*position, close),
                    |menu, sort| {
                        menu.item(
                            sort.label(),
                            check(sort == current),
                            false,
                            move |_, _, cx| {
                                prefs::edit(cx, |settings| settings.member_sort = sort);
                            },
                        )
                    },
                )
            }
            Menu::User(position, user) => {
                let on_profile = {
                    let view = view.clone();
                    move |user: &UserRef, _: &mut Window, cx: &mut App| {
                        let user = user.clone();
                        view.update(cx, |_, cx| cx.emit(MemberPanelEvent::MemberClicked(user)))
                            .ok();
                    }
                };
                let on_error = move |error: String, cx: &mut App| {
                    view.update(cx, |this, cx| {
                        this.error = Some(format!("Could not open the chat: {error}").into());
                        cx.notify();
                    })
                    .ok();
                };
                user_menu(
                    ContextMenu::new(*position, close),
                    user,
                    cx,
                    on_profile,
                    on_error,
                )
            }
        })
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let joined = self.joined_count();
        let can_invite = self.members.as_ref().is_some_and(|list| list.can_invite);
        let filter_open = matches!(self.menu, Some(Menu::Filter(_)));
        let sort_open = matches!(self.menu, Some(Menu::Sort(_)));
        let sort = Self::sort(cx);
        let title_tip = SharedString::from(format!("{joined} Members"));
        h_flex()
            .h(px(54.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .id("members-title")
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .text_size(px(font_size::CALLOUT))
                    .line_height(px(20.))
                    .tooltip(move |_, cx| Tooltip::text(title_tip.clone(), cx))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Members"),
                    )
                    .when(self.members.is_some(), |el| {
                        el.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .opacity(0.6)
                                .child(compact_count(joined)),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(4.))
                    .child(
                        header_button(
                            "members-filter",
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
                            "members-sort",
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
                                "members-invite",
                                Icon::UserPlus,
                                "Invite".into(),
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(MemberPanelEvent::Invite))),
                        )
                    })
                    .child(
                        header_button("members-close", Icon::Cross, "Close".into(), false, &theme)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(MemberPanelEvent::Close))),
                    ),
            )
    }

    fn joined_count(&self) -> usize {
        self.members.as_ref().map_or(0, |list| {
            list.members
                .iter()
                .filter(|member| member.membership == Membership::Joined)
                .count()
        })
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let searching = !self.search.read(cx).value().trim().is_empty();
        let matched = self.list.matched;
        let (chip_bg, chip_fg) = if matched > 0 {
            (theme.success_container, theme.success_on_container)
        } else {
            (theme.critical_container, theme.critical_on_container)
        };
        h_flex()
            .h(px(36.))
            .mx(px(8.))
            .pl(px(10.))
            .pr(px(6.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .bg(theme.surface_variant)
            .border_1()
            .border_color(theme.surface_variant_line)
            .cursor_text()
            .child(icon(Icon::Search, px(14.)).color(theme.foreground.opacity(0.75)))
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .when(searching, |el| {
                el.child(
                    h_flex()
                        .id("members-search-results")
                        .flex_none()
                        .h(px(22.))
                        .pl(px(8.))
                        .pr(px(6.))
                        .gap(px(4.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(chip_bg)
                        .text_color(chip_fg)
                        .text_size(px(font_size::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .child(search_results_label(matched))
                        .child(icon(Icon::Cross, px(12.)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_search(window, cx);
                            this.search.focus_handle(cx).focus(window, cx);
                        })),
                )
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
                        .text_size(px(font_size::CAPTION2))
                        .line_height(px(14.))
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
}

/// A quiet 28 px icon button of the drawer header.
fn header_button(
    id: &'static str,
    glyph: Icon,
    tip: String,
    pressed: bool,
    theme: &Theme,
) -> Stateful<gpui::Div> {
    let hover = theme.list_hover;
    let tip = SharedString::from(tip);
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .when(pressed, |el| el.bg(theme.list_active))
        .hover(move |el| el.bg(hover))
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .child(if glyph == Icon::Cross {
            icon_20(glyph)
        } else {
            icon(glyph, px(16.))
        })
}

struct RowData {
    index: usize,
    offline: bool,
    typing: bool,
    selected: bool,
}

/// One member: avatar with a presence badge while reachable, the name in the
/// colour of their profile ("Bot" under it for bots), then a typing badge and
/// a shield for admins and room creators.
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
    let matrix = if state.own_user_id() == Some(member.user_id.as_str()) {
        state
            .presences
            .get(&member.user_id)
            .map(|p| p.state)
            .or(Some(state.own_presence.presence))
    } else {
        state.presences.get(&member.user_id).map(|p| p.state)
    };
    // Plain unless the member picked a colour for their name.
    let color = profile
        .and_then(|p| p.name_color())
        .map(|_| name_color(&member.user_id, profile, theme))
        .unwrap_or(theme.foreground);
    let name = member.name().to_owned();
    let avatar = Avatar::new(name.clone())
        .seed(member.user_id.clone())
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
    let for_menu = user.clone();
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
        .child(avatar)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(font_size::BODY))
                        .line_height(px(18.))
                        .text_color(color)
                        .child(name),
                )
                .when(member.bot, |el| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(font_size::CAPTION2))
                            .line_height(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("Bot"),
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
            let user = for_menu.clone();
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
        let incomplete = self.members.as_ref().is_some_and(|list| list.incomplete);
        let query = self.search.read(cx).value().to_owned();
        let show_search =
            self.members.is_some() && shows_member_search(self.joined_count(), &query);
        let note = |text: SharedString| {
            div()
                .px(px(12.))
                .py(px(12.))
                .text_size(px(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body = match &self.members {
            Some(_) if self.list.matched == 0 && query.trim().is_empty() => {
                note(no_members_label(self.filter).into())
                    .text_center()
                    .into_any_element()
            }
            Some(_) if self.list.rows.is_empty() => div().flex_1().into_any_element(),
            Some(members) => self.render_list(members.clone(), cx),
            None if self.error.is_none() => h_flex()
                .p_4()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            None => div().into_any_element(),
        };

        v_flex()
            .w(PANEL_WIDTH)
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
            .child(self.render_header(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .pt(px(8.))
                    .gap(px(8.))
                    .when(show_search, |el| el.child(self.render_search(cx)))
                    .children(self.error.clone().map(|error| {
                        div()
                            .px(px(12.))
                            .text_size(px(font_size::BODY))
                            .text_color(theme.danger)
                            .child(error)
                    }))
                    .children(incomplete.then(|| {
                        note("The server could not be reached; this list may be incomplete.".into())
                    }))
                    .child(body),
            )
            .children(self.render_menu(cx))
    }
}
