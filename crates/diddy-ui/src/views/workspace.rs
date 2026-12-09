use diddy_core::{RoomSummary, SessionState, SyncState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, avatar::Avatar, h_flex, label::Label, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{ElementId, Entity, FontWeight, SharedString, Window, div, px};

use crate::state::AppState;
use crate::theme;

pub struct Workspace {
    state: Entity<AppState>,
    composer: Entity<InputState>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();

        let composer = cx.new(|cx| InputState::new(window, cx).placeholder("Write a message"));
        cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.send(window, cx);
                }
            },
        )
        .detach();

        Self { state, composer }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.composer.read(cx).value().trim().to_string();
        let state = self.state.read(cx);
        let Some(room_id) = state.selected_room.clone() else {
            return;
        };
        if body.is_empty() {
            return;
        }
        let send = state.core().send_text(room_id, body);
        self.composer
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.background_spawn(async move {
            if let Err(err) = send.await {
                tracing::warn!("sending failed: {err:#}");
            }
        })
        .detach();
    }

    fn logout(&mut self, cx: &mut Context<Self>) {
        let logout = self.state.read(cx).core().logout();
        cx.background_spawn(async move {
            if let Err(err) = logout.await {
                tracing::warn!("logout failed: {err:#}");
            }
        })
        .detach();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = match &state.session {
            SessionState::LoggedIn { user_id, .. } => user_id.clone(),
            _ => String::new(),
        };
        let selected = state.selected_room.clone();
        let sync = state.sync.clone();
        let rooms = state.rooms.clone();

        let rooms: Vec<_> = rooms
            .iter()
            .map(|room| {
                let active = selected.as_deref() == Some(room.id.as_str());
                self.render_room_item(room, active, cx)
            })
            .collect();

        v_flex()
            .w(px(280.))
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .child(Label::new("Rooms").font_weight(FontWeight::SEMIBOLD))
                    .child(div().flex_1())
                    .child(sync_badge(&sync, &theme)),
            )
            .child(
                v_flex()
                    .id("room-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_2()
                    .gap_0p5()
                    .children(rooms),
            )
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(Avatar::new().name(user_id.clone()).size(px(28.)))
                    .child(Label::new(user_id).text_sm().flex_1().truncate())
                    .child(
                        Button::new("logout")
                            .ghost()
                            .label("Sign out")
                            .on_click(cx.listener(|this, _, _, cx| this.logout(cx))),
                    ),
            )
    }

    fn render_room_item(
        &self,
        room: &RoomSummary,
        active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let room_id = room.id.clone();
        let badge = (room.unread_notifications > 0).then(|| {
            let color = if room.unread_highlights > 0 {
                theme::brand()
            } else {
                theme.muted_foreground
            };
            div()
                .px_1p5()
                .rounded_full()
                .bg(color)
                .text_xs()
                .text_color(theme.background)
                .child(room.unread_notifications.to_string())
        });

        h_flex()
            .id(ElementId::Name(SharedString::from(room.id.clone())))
            .px_2()
            .py_1p5()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .when(active, |el| el.bg(theme.list_active))
            .hover(|el| el.bg(theme.list_hover))
            .child(Avatar::new().name(room.name.clone()).size(px(28.)))
            .child(Label::new(room.name.clone()).flex_1().truncate())
            .children(badge)
            .on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state
                    .update(cx, |state, cx| state.select_room(room_id, cx));
            }))
    }

    fn render_room(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let state = self.state.read(cx);
        let Some(room) = state.selected_room() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Label::new("Select a room.").text_color(theme.muted_foreground))
                .into_any_element();
        };

        v_flex()
            .flex_1()
            .h_full()
            .child(
                h_flex()
                    .h(px(52.))
                    .px_4()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Avatar::new().name(room.name.clone()).size(px(28.)))
                    .child(Label::new(room.name.clone()).font_weight(FontWeight::SEMIBOLD)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(Label::new("No timeline yet.").text_color(theme.muted_foreground)),
            )
            .child(div().p_3().child(Input::new(&self.composer)))
            .into_any_element()
    }
}

fn sync_badge(sync: &SyncState, theme: &gpui_kit::component::Theme) -> impl IntoElement {
    let (text, color) = match sync {
        SyncState::Running => ("connected", theme.success),
        SyncState::Idle => ("connecting…", theme.muted_foreground),
        SyncState::Offline => ("offline", theme.warning),
        SyncState::Error(_) => ("error", theme.danger),
    };
    Label::new(text).text_xs().text_color(color)
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let expired = self.state.read(cx).session_expired.then(|| {
            div()
                .px_4()
                .py_2()
                .bg(theme.danger)
                .text_color(theme.danger_foreground)
                .child("Your session has expired. Sign out and sign in again.")
        });
        v_flex().size_full().children(expired).child(
            h_flex()
                .flex_1()
                .min_h_0()
                .child(self.render_sidebar(cx))
                .child(self.render_room(cx)),
        )
    }
}
