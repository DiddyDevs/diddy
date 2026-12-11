//! The right-hand panel with a room's joined and invited members.

use std::rc::Rc;

use diddy_core::{Core, CoreEvent, RoomMembers, UserRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Entity, EventEmitter, Focusable as _, FontWeight, MouseButton, MouseDownEvent,
    Pixels, Point, SharedString, UniformListScrollHandle, Window, div, px, uniform_list,
};

use super::user_menu::user_menu;
use crate::components::{
    Avatar, InputEvent, Spinner, TextInput, Tooltip, h_flex, icon, icon_20, v_flex,
};
use crate::icons::Icon;
use crate::membership_model::{
    MemberRow, compact_count, member_order, member_result_count, member_result_label, member_rows,
    member_search_visible,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};

/// The previous client's drawer is 280 px wide (`MembersDrawer.css.ts`).
const PANEL_WIDTH: Pixels = px(280.);
/// Same as the room header, so the two hairlines line up.
const HEADER_HEIGHT: Pixels = px(54.);
/// Headers and members share it: the list is virtualised with uniform rows.
const ROW_HEIGHT: Pixels = px(40.);

pub enum MemberPanelEvent {
    Close,
    Invite,
    /// A member was clicked; their profile card opens.
    MemberClicked(UserRef),
}

pub struct MemberPanel {
    core: Core,
    state: Entity<AppState>,
    room_id: String,
    filter: Entity<TextInput>,
    /// `None` while loading.
    members: Option<Rc<RoomMembers>>,
    /// Display order of `members`.
    order: Vec<usize>,
    /// What the list shows: `order` after filtering, with section headers.
    rows: Rc<Vec<MemberRow>>,
    error: Option<SharedString>,
    scroll: UniformListScrollHandle,
    /// The right-click menu of a member, where it was opened.
    menu: Option<(Point<Pixels>, UserRef)>,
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
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
            if let CoreEvent::Members { room_id, result } = event
                && *room_id == this.room_id
            {
                this.apply(result, cx);
            }
        })
        .detach();
        // Presence dots follow the app state.
        cx.observe(&state, |_, _, cx| cx.notify()).detach();

        let filter = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Type name...")
                .bare(true)
                .text_size(font_size::BODY)
        });
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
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
            filter,
            members: None,
            order: Vec::new(),
            rows: Rc::default(),
            error: None,
            scroll: UniformListScrollHandle::new(),
            menu: None,
        }
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    fn apply(&mut self, result: &Result<RoomMembers, String>, cx: &mut Context<Self>) {
        match result {
            Ok(members) => {
                self.order = member_order(&members.members);
                self.members = Some(Rc::new(members.clone()));
                self.error = None;
                self.rebuild_rows(cx);
            }
            Err(error) => self.error = Some(error.clone().into()),
        }
        cx.notify();
    }

    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        self.rows = Rc::new(self.members.as_ref().map_or_else(Vec::new, |list| {
            member_rows(&list.members, &self.order, self.filter.read(cx).value())
        }));
        cx.notify();
    }

    fn render_list(&self, members: Rc<RoomMembers>, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows.clone();
        let state = self.state.clone();
        let panel = cx.weak_entity();
        uniform_list("member-list", rows.len(), move |range, _, cx| {
            let theme = cx.theme().clone();
            range
                .map(|ix| match rows[ix] {
                    MemberRow::Header { label, count } => h_flex()
                        .h(ROW_HEIGHT)
                        .px_3()
                        .items_end()
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(format!("{} — {count}", label.to_uppercase()))
                        .into_any_element(),
                    MemberRow::Member(index) => {
                        let member = &members.members[index];
                        let name = member.name().to_owned();
                        let user_id = member.user_id.clone();
                        let tooltip = SharedString::from(user_id.clone());
                        state.update(cx, |state, cx| state.ensure_profile(&user_id, cx));
                        let profile = state.read(cx).profile(&user_id);
                        let name_style = super::styled_name::name_style_of(profile, cx);
                        let plate = super::profile_decor::nameplate_of(profile, cx).map(|plate| {
                            super::profile_decor::nameplate_backdrop(
                                &plate,
                                theme.sidebar,
                                px(0.),
                                cx,
                            )
                        });
                        let presence = state
                            .read(cx)
                            .presences
                            .get(&user_id)
                            .map(|presence| presence.state);
                        let avatar = Avatar::new(name.clone())
                            .image(member.avatar_url.clone())
                            .size(px(28.));
                        let avatar = match presence {
                            Some(presence) => avatar.presence(presence),
                            None => avatar,
                        };
                        let user = UserRef {
                            id: user_id,
                            name: name.clone(),
                            avatar_url: member.avatar_url.clone(),
                        };
                        let panel = panel.clone();
                        let menu_panel = panel.clone();
                        let menu_user = user.clone();
                        h_flex()
                            .id(("member", index))
                            .h(ROW_HEIGHT)
                            .w_full()
                            .px_3()
                            .gap_2()
                            .cursor_pointer()
                            .hover(|el| el.bg(theme.list_hover))
                            .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
                            .when(plate.is_some(), |el| el.relative().overflow_hidden())
                            .children(plate)
                            .child(avatar)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .when(member.invited, |el| {
                                        el.text_color(theme.muted_foreground)
                                    })
                                    .child(super::styled_name::styled_name(
                                        name,
                                        &name_style,
                                        None,
                                    )),
                            )
                            .children(member.role().label().map(|label| {
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(label)
                            }))
                            .on_click(move |_, _, cx| {
                                let user = user.clone();
                                panel
                                    .update(cx, |_, cx| {
                                        cx.emit(MemberPanelEvent::MemberClicked(user))
                                    })
                                    .ok();
                            })
                            .on_mouse_down(
                                MouseButton::Right,
                                move |event: &MouseDownEvent, _, cx| {
                                    let user = menu_user.clone();
                                    menu_panel
                                        .update(cx, |this, cx| {
                                            this.menu = Some((event.position, user));
                                            cx.notify();
                                        })
                                        .ok();
                                },
                            )
                            .into_any_element()
                    }
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .flex_1()
        .into_any_element()
    }
}

impl MemberPanel {
    /// Joined members for the header count: the loaded list, or the room's
    /// own count until it arrives.
    fn joined_count(&self, cx: &App) -> u64 {
        match &self.members {
            Some(list) => list.members.iter().filter(|m| !m.invited).count() as u64,
            None => self
                .state
                .read(cx)
                .rooms
                .iter()
                .find(|room| room.id == self.room_id)
                .map_or(0, |room| room.member_count),
        }
    }

    /// The previous client's search field: a search icon, the field and,
    /// while something is typed, a "N Results" chip that clears it.
    fn render_search(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let typed = !self.filter.read(cx).value().is_empty();
        let chip = typed.then(|| {
            let found = member_result_count(&self.rows);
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
                .text_size(px(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .child(member_result_label(found))
                .child(icon(Icon::Cross, px(12.)).color(fg))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.filter
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.filter.focus_handle(cx).focus(window, cx);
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
            .child(div().flex_1().min_w_0().child(self.filter.clone()))
            .children(chip)
    }
}

/// A quiet 36 px icon button of the header, as in the room header.
fn header_button(
    id: &'static str,
    glyph: Icon,
    tooltip: &'static str,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover = theme.list_hover;
    div()
        .id(id)
        .size(px(36.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .tooltip(move |_, cx| Tooltip::text(tooltip, cx))
        .child(icon_20(glyph))
        .on_click(on_click)
}

impl Render for MemberPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let can_invite = self.members.as_ref().is_some_and(|list| list.can_invite);
        let incomplete = self.members.as_ref().is_some_and(|list| list.incomplete);
        let joined = self.joined_count(cx);
        let show_search = member_search_visible(joined, self.filter.read(cx).value());
        let note = |text: SharedString| {
            div()
                .px_3()
                .py_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body = match &self.members {
            // The search chip already says "No Results".
            Some(_) if self.rows.is_empty() => div().into_any_element(),
            Some(members) => self.render_list(members.clone(), cx),
            None if self.error.is_none() => h_flex()
                .p_4()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            None => div().into_any_element(),
        };
        let title_tooltip = SharedString::from(format!("{joined} Members"));
        let search = show_search.then(|| self.render_search(&theme, cx));

        let menu = self.menu.clone().map(|(position, user)| {
            let (profile_view, dismiss_view) = (cx.weak_entity(), cx.weak_entity());
            let profile_user = user.clone();
            user_menu(
                position,
                user,
                cx,
                move |_, cx| {
                    let user = profile_user.clone();
                    profile_view
                        .update(cx, |_, cx| cx.emit(MemberPanelEvent::MemberClicked(user)))
                        .ok();
                },
                move |_, cx| {
                    dismiss_view
                        .update(cx, |this, cx| {
                            this.menu = None;
                            cx.notify();
                        })
                        .ok();
                },
            )
        });

        // Set apart from the chat by the room list's tone instead of a line,
        // like the previous client.
        v_flex()
            .w(PANEL_WIDTH)
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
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
                            .text_size(px(font_size::CALLOUT))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .tooltip(move |_, cx| Tooltip::text(title_tooltip.clone(), cx))
                            .child("Members")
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
                            .when(can_invite, |el| {
                                el.child(header_button(
                                    "member-invite",
                                    Icon::UserPlus,
                                    "Invite",
                                    &theme,
                                    cx.listener(|_, _, _, cx| cx.emit(MemberPanelEvent::Invite)),
                                ))
                            })
                            .child(header_button(
                                "member-close",
                                Icon::Cross,
                                "Close",
                                &theme,
                                cx.listener(|_, _, _, cx| cx.emit(MemberPanelEvent::Close)),
                            )),
                    ),
            )
            .children(search)
            .children(self.error.clone().map(|error| {
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(error)
            }))
            .children(incomplete.then(|| {
                note("The server could not be reached; this list may be incomplete.".into())
            }))
            .child(body)
            .children(menu)
    }
}
