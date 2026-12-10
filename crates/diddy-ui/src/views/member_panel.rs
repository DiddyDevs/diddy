//! The right-hand panel with a room's joined and invited members.

use std::rc::Rc;

use diddy_core::{Core, CoreEvent, RoomMembers, UserRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, Entity, EventEmitter, FontWeight, MouseButton, MouseDownEvent, Pixels, Point,
    SharedString, UniformListScrollHandle, Window, div, px, uniform_list,
};

use super::user_menu::user_menu;
use crate::components::{Avatar, Button, InputEvent, Spinner, TextInput, Tooltip, h_flex, v_flex};
use crate::membership_model::{MemberRow, member_order, member_rows};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

const PANEL_WIDTH: Pixels = px(260.);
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

        let filter = cx.new(|cx| TextInput::new(window, cx).placeholder("Search members"));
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
                                    .child(name),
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

impl Render for MemberPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let can_invite = self.members.as_ref().is_some_and(|list| list.can_invite);
        let incomplete = self.members.as_ref().is_some_and(|list| list.incomplete);
        let note = |text: SharedString| {
            div()
                .px_3()
                .py_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body = match &self.members {
            Some(_) if self.rows.is_empty() => note("No members match.".into()).into_any_element(),
            Some(members) => self.render_list(members.clone(), cx),
            None if self.error.is_none() => h_flex()
                .p_4()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            None => div().into_any_element(),
        };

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

        v_flex()
            .w(PANEL_WIDTH)
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .h(px(52.))
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Members"))
                    .child(div().flex_1())
                    .when(can_invite, |el| {
                        el.child(
                            Button::new("member-invite", "Invite").primary().on_click(
                                cx.listener(|_, _, _, cx| cx.emit(MemberPanelEvent::Invite)),
                            ),
                        )
                    })
                    .child(
                        Button::new("member-close", "✕")
                            .ghost()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(MemberPanelEvent::Close))),
                    ),
            )
            .child(div().p_2().child(self.filter.clone()))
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
