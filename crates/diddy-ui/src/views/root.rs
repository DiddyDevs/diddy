use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{Entity, Window, div};

use super::{LoginView, Workspace};
use crate::components::{Spinner, v_flex};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

pub struct DiddyRoot {
    state: Entity<AppState>,
    login: Entity<LoginView>,
    workspace: Entity<Workspace>,
}

impl DiddyRoot {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let mut unread = state.read(cx).unread_total();
        cx.observe_in(&state, window, move |_, state, window, cx| {
            let total = state.read(cx).unread_total();
            if unread != total {
                unread = total;
                window.set_window_title(&crate::desktop::window_title(total));
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.state.update(cx, |state, _| {
                state.set_window_focused(window.is_window_active());
            });
        })
        .detach();
        state.update(cx, |state, _| {
            state.set_window_focused(window.is_window_active())
        });
        Self {
            state,
            login: cx.new(|cx| LoginView::new(window, cx)),
            workspace: cx.new(|cx| Workspace::new(window, cx)),
        }
    }
}

impl Render for DiddyRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content = match &self.state.read(cx).session {
            SessionState::LoggedOut => self.login.clone().into_any_element(),
            SessionState::LoggedIn { .. } => self.workspace.clone().into_any_element(),
            SessionState::Restoring => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .child(Spinner::new())
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("Loading session…"),
                )
                .into_any_element(),
        };
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(content)
    }
}
