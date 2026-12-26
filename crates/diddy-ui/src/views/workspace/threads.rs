//! The "Threads" button in the room header and the thread list it opens.

use diddy_core::{ThreadUnread, total_unread};
use gpui::prelude::*;
use gpui::{Entity, Window};

use super::Workspace;
use crate::components::IconButton;
use crate::icons::Icon;
use crate::theme::ActiveTheme as _;
use crate::views::message_actions::thread_unread_badge;
use crate::views::thread_list::{ThreadList, ThreadListEvent};

impl Workspace {
    /// The header button, with the number of unread threads at its corner.
    pub(super) fn render_threads_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = self.state.read(cx);
        let total = state
            .selected_room
            .as_deref()
            .and_then(|room| state.threads_of(room))
            .map(|threads| total_unread(threads.unread.values()))
            .unwrap_or_default();
        let theme = cx.theme();
        let badge = (total.threads > 0).then(|| {
            let unread = ThreadUnread {
                count: total.threads as u64,
                highlight: total.highlight,
            };
            thread_unread_badge(unread, theme)
        });
        IconButton::new("room-threads", Icon::Message, diddy_i18n::t!("Threads"))
            .active(self.message_ui.thread_list.is_some())
            .badge(badge)
            .on_click({
                let this = cx.weak_entity();
                move |_, window, cx| {
                    this.update(cx, |this, cx| this.toggle_thread_list(window, cx))
                        .ok();
                }
            })
    }

    pub(super) fn toggle_thread_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.message_ui.thread_list.take().is_some() {
            self.sync_member_panel(window, cx);
            cx.notify();
            return;
        }
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        // There is room for one side panel.
        self.close_thread_panel(cx);
        self.state
            .update(cx, |state, cx| state.set_show_members(false, cx));
        let list = cx.new(|cx| ThreadList::new(room_id, cx));
        cx.subscribe_in(&list, window, Self::on_thread_list)
            .detach();
        self.message_ui.thread_list = Some(list);
        cx.notify();
    }

    pub(super) fn thread_list(&self) -> Option<Entity<ThreadList>> {
        self.message_ui.thread_list.clone()
    }

    fn on_thread_list(
        &mut self,
        _: &Entity<ThreadList>,
        event: &ThreadListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ThreadListEvent::Close => {
                self.close_thread_panel(cx);
                self.sync_member_panel(window, cx);
            }
            ThreadListEvent::Open { root_event_id } => {
                self.open_thread(root_event_id.clone(), window, cx)
            }
        }
    }
}
