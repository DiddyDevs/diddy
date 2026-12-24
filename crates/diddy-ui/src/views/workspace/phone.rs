//! The workspace of a phone: the lists with the tab bar, and the room or page that slides over
//! them.

use gpui::prelude::*;
use gpui::{BackGestureEvent, BackGesturePhase, Div, Window, div, px, relative};
use web_time::Instant;

use super::Workspace;
use crate::components::{h_flex, v_flex};
use crate::phone_model::{Back, Open, SLIDE, back, slide};
use crate::rail::RailSelection;
use crate::theme::ActiveTheme as _;
use crate::views::{phone, sidebar};

impl Workspace {
    /// How far what is open covers the lists now. Asks for the next frame while that changes.
    pub(super) fn phone_slide(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        let state = self.state.read(cx);
        let shown = (!state.shows_lists()).then(|| match &state.page {
            Some(page) => format!("{page:?}"),
            None => state.selected_room.clone().unwrap_or_default(),
        });
        let moves = state.moves();
        let now = Instant::now();
        if std::mem::replace(&mut self.nav_moves, moves) != moves {
            self.nav.reopen(now);
        }
        self.nav.sync(shown, now);
        // Reduced motion shows the end at once.
        if cx.reduce_motion() {
            return self.nav.openness(now + SLIDE);
        }
        if self.nav.is_moving(now) {
            window.request_animation_frame();
        }
        self.nav.openness(now)
    }

    /// The lists, and `card` with what is open over them.
    pub(super) fn phone_columns(&self, card: Div, openness: f32, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let (card_left, lists_left) = slide(openness);
        let open = !self.state.read(cx).shows_lists();
        let lists = (openness < 1.).then(|| {
            let state = self.state.read(cx);
            // Grouped lists lie on another colour than the chats.
            let mut background = theme.window;
            let lists = if state.spaces_overview {
                phone::spaces(&self.membership.dialogs, cx).into_any_element()
            } else if state.rail == RailSelection::Inbox {
                phone::inbox(cx).into_any_element()
            } else {
                background = theme.background;
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(sidebar::cached(&self.sidebar))
                    .into_any_element()
            };
            v_flex()
                .absolute()
                .top_0()
                .left(relative(lists_left))
                .size_full()
                .bg(background)
                .child(lists)
                .child(phone::tab_bar(cx))
        });
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .children(lists)
            .when(open, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(relative(card_left))
                        .size_full()
                        .flex()
                        .occlude()
                        .when(openness < 1., |el| {
                            el.border_l(px(0.5)).border_color(theme.border)
                        })
                        .child(card),
                )
            })
    }

    fn open_over_lists(&self, cx: &Context<Self>) -> Open {
        let state = self.state.read(cx);
        let room = state.selected_room.as_deref();
        Open {
            viewer: self.viewer.is_some()
                || self.text_viewer.is_some()
                || self.pdf_viewer.is_some(),
            profile: self.profile_card.is_some(),
            thread: self.thread_panel().is_some() || self.thread_list().is_some(),
            members: state.show_members,
            call_chat: state.calls.chat_open
                && room.is_some_and(|id| state.calls.shows_call_view(id)),
            content: !state.shows_lists(),
        }
    }

    /// The swipe from the left edge. A room follows the finger, anything over it just closes.
    pub(super) fn on_back_gesture(
        &mut self,
        event: &BackGestureEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.phase {
            BackGesturePhase::Started | BackGesturePhase::Progressed => {
                if back(self.open_over_lists(cx)) == Some(Back::Content) && self.lists_are_next(cx)
                {
                    self.nav.swipe(event.progress);
                }
            }
            BackGesturePhase::Cancelled => self.nav.stay(Instant::now()),
            BackGesturePhase::Committed => self.go_back(window, cx),
        }
        cx.notify();
    }

    /// Whether the lists are under what is open: a page can also lie over a room.
    fn lists_are_next(&self, cx: &Context<Self>) -> bool {
        let state = self.state.read(cx);
        state.page.is_none() || state.selected_room().is_none()
    }

    /// Closes the topmost thing over the lists.
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match back(self.open_over_lists(cx)) {
            Some(Back::Viewer) => {
                self.viewer = None;
                self.text_viewer = None;
                self.pdf_viewer = None;
            }
            Some(Back::Profile) => self.profile_card = None,
            Some(Back::Thread) => self.close_thread_panel(cx),
            Some(Back::Members) => self
                .state
                .update(cx, |state, cx| state.set_show_members(false, cx)),
            Some(Back::CallChat) => self.state.update(cx, |state, cx| {
                state.calls.chat_open = false;
                cx.notify();
            }),
            Some(Back::Content) if self.lists_are_next(cx) => {
                // The keyboard goes with the room.
                self.focus_handle.focus(window, cx);
                if let Some(leaving) = self.nav.leave(Instant::now()) {
                    // It stays open until it has slid out of sight.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(SLIDE).await;
                        this.update(cx, |this, cx| {
                            if this.nav.is_over(leaving) {
                                this.state.update(cx, |state, cx| state.go_back(cx));
                            }
                        })
                        .ok();
                    })
                    .detach();
                }
            }
            Some(Back::Content) => self.state.update(cx, |state, cx| state.go_back(cx)),
            // From the rooms of a space back to the spaces.
            None => {
                if matches!(self.state.read(cx).rail, RailSelection::Space(_)) {
                    self.state.update(cx, |state, cx| state.show_spaces(cx));
                }
            }
        }
        cx.notify();
    }
}
