use gpui::prelude::*;
use gpui::{Entity, FontWeight, Window, div, px};

use super::{SecurityCenter, Sidebar};
use crate::components::{Avatar, InputEvent, TextInput, h_flex, v_flex};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

pub struct Workspace {
    state: Entity<AppState>,
    composer: Entity<TextInput>,
    sidebar: Entity<Sidebar>,
    security: Entity<SecurityCenter>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();

        let composer = cx.new(|cx| TextInput::new(window, cx).placeholder("Write a message"));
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

        let security = cx.new(|cx| SecurityCenter::new(window, cx));
        cx.observe(&security, |_, _, cx| cx.notify()).detach();
        let sidebar = cx.new(|cx| Sidebar::new(security.clone(), window, cx));

        Self {
            state,
            composer,
            sidebar,
            security,
        }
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

    fn render_room(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let Some(room) = state.selected_room() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("Select a room."),
                )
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
                    .child(Avatar::new(room.name.clone()).size(px(28.)))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(room.name.clone()),
                    ),
            )
            .child(
                v_flex().flex_1().items_center().justify_center().child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("No timeline yet."),
                ),
            )
            .child(div().p_3().child(self.composer.clone()))
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let expired = self.state.read(cx).session_expired.then(|| {
            div()
                .px_4()
                .py_2()
                .bg(theme.danger)
                .text_color(theme.danger_foreground)
                .child("Your session has expired. Sign out and sign in again.")
        });
        let notices = expired
            .into_iter()
            .chain(super::update_banner::render(&self.state, cx));
        let verify_banner = self.security.update(cx, |security, cx| security.banner(cx));
        v_flex()
            .size_full()
            .relative()
            .children(notices)
            .children(verify_banner)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar.clone())
                    .child(self.render_room(cx)),
            )
            // Dialogs fill the whole workspace, so they come last.
            .child(self.security.clone())
    }
}
