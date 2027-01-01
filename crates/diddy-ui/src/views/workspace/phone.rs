//! The workspace of a phone: the lists with the tab bar, and the screens that slide over them
//! and over each other.

use diddy_core::RoomSummary;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, BackGestureEvent, BackGesturePhase, Div, Pixels, StyleRefinement, Window,
    canvas, div, px,
};
use web_time::Instant;

use super::Workspace;
use super::composer::{ComposerGlass, on_glass};
use crate::components::v_flex;
use crate::phone_model::TOUCH_TARGET;
use crate::phone_model::{Back, Open, Screen, back, screens, slide};
use crate::rail::RailSelection;
use crate::state::Page;
use crate::theme::ActiveTheme as _;
use crate::views::{phone, sidebar, sync_banner};
use crate::visits_model::Direction;

impl Workspace {
    /// How many steps there are to go back, for the browser's history.
    #[cfg(target_family = "wasm")]
    pub(crate) fn back_depth(&self, cx: &App) -> usize {
        let open = self.open_over_lists(cx);
        let looked_at = usize::from(open.search) + usize::from(open.viewer);
        let state = self.state.read(cx);
        if state.phone {
            // A profile is a sheet there, counted with the other sheets.
            self.nav.staying(screens(open).len()) + looked_at
        } else {
            state.back_len() + looked_at + usize::from(open.profile)
        }
    }

    /// For a second press of back while a screen still slides out: that one is closed at once.
    #[cfg(target_family = "wasm")]
    pub(crate) fn finish_leaving(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.nav.is_leaving() {
            return;
        }
        self.close_top_screen(window, cx);
        let open = screens(self.open_over_lists(cx));
        let keys = open.iter().map(|&screen| self.screen_key(screen, cx));
        let keys = keys.collect();
        self.nav.sync(keys);
    }

    fn open_over_lists(&self, cx: &App) -> Open {
        let state = self.state.read(cx);
        let room = state.selected_room().map(|room| room.id.as_str());
        Open {
            search: self.quick_search.is_some(),
            viewer: self.viewer.is_some()
                || self.text_viewer.is_some()
                || self.pdf_viewer.is_some(),
            profile: self.profile_card.is_some(),
            threads: room.is_some() && self.thread_list().is_some(),
            thread: room.is_some() && self.thread_panel().is_some(),
            members: state.show_members
                && match &state.page {
                    // A lobby has the members of its space.
                    Some(page) => matches!(page, Page::Lobby(_)),
                    None => room.is_some(),
                },
            call: state.calls.screen().is_some(),
            page: state.page.is_some(),
            room: room.is_some(),
        }
    }

    /// Tells one screen from another of its kind, so that opening it slides and changing it
    /// does not.
    fn screen_key(&self, screen: Screen, cx: &Context<Self>) -> String {
        let state = self.state.read(cx);
        match screen {
            Screen::Room => state.selected_room.clone().unwrap_or_default(),
            Screen::Page => format!("{:?}", state.page),
            screen => format!("{screen:?}"),
        }
    }

    /// The lists and what lies over them.
    pub(super) fn phone_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let open = screens(self.open_over_lists(cx));
        let keys = open.iter().map(|&screen| self.screen_key(screen, cx));
        let keys: Vec<_> = keys.collect();
        let depth = keys.len();
        if self.nav_depth != depth {
            // Nobody types into what is covered now or gone.
            if depth > self.nav_depth && !open.is_empty() {
                self.leave_fields(window, cx);
            }
            self.nav_depth = depth;
            phone::layers_changed();
        }
        let moves = self.state.read(cx).moves();
        if std::mem::replace(&mut self.nav_moves, moves) != moves {
            self.nav.reopen();
        }
        self.nav.sync(keys);
        let frame = self.nav.frame(Instant::now(), cx.reduce_motion());
        if frame.moving {
            window.request_animation_frame();
        }
        if let Some(left) = frame.left {
            // Not while everything is being drawn.
            cx.defer_in(window, move |this, window, cx| {
                if this.nav.is_over(left) {
                    this.close_top_screen(window, cx);
                }
            });
        }

        let (top_left, under_left) = slide(frame.openness);
        let shade = gpui::black().opacity(phone::SHADE * frame.openness);
        let mut layers = Vec::new();
        let covered = frame.openness >= 1.;
        let lists_shown = open.len() < 2 && !(covered && open.len() == 1);
        if std::mem::replace(&mut self.lists_shown, lists_shown) && !lists_shown {
            // Its pictures may make way for those of a room.
            self.sidebar
                .update(cx, |_, cx| crate::media_budget::leave_room(cx));
        }
        if lists_shown {
            let left = if open.is_empty() { 0. } else { under_left };
            let lists = self.phone_lists(window, cx);
            layers.push(phone::layer(left).child(lists));
        }
        if let [.., under, _] = open[..]
            && !covered
        {
            let under = self.phone_screen(under, window, cx);
            layers.push(phone::layer(under_left).child(under));
        }
        if let Some(&top) = open.last() {
            if !covered {
                // What a screen slides over cannot be tapped any more, but the way back can, from
                // the moment on and at the place where one expects its button. While the screen
                // slides out again what comes to light is there at once.
                let comes = !self.nav.is_leaving();
                layers.push(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(shade)
                        .when(comes, |el| el.occlude().child(phone::early_back())),
                );
            }
            let screen = self.phone_screen(top, window, cx);
            layers.push(
                phone::layer(top_left)
                    .occlude()
                    .when(!covered, phone::edge)
                    .child(screen),
            );
        }
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .children(layers)
            .child(phone::hear_back_gesture(cx.listener(
                |this, event: &BackGestureEvent, window, cx| {
                    if this.on_back_gesture(event, window, cx) {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                },
            )))
    }

    /// Takes the list of the tab on screen back to its start.
    pub(crate) fn lists_to_top(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).you_tab {
            self.you.update(cx, |you, cx| you.scroll_to_top(cx));
        } else {
            self.sidebar
                .update(cx, |sidebar, cx| sidebar.scroll_to_top(cx));
        }
    }

    /// The first screens of the tabs, with the bar under them.
    fn phone_lists(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let system_bar = phone::system_bar(window, cx);
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let no_space = matches!(state.rail, RailSelection::Space(_)) && state.spaces.is_empty();
        let tab: AnyElement = if state.you_tab {
            self.you.clone().into_any_element()
        } else if no_space {
            phone::no_spaces(&self.membership.dialogs, cx).into_any_element()
        } else {
            sidebar::cached(&self.sidebar).into_any_element()
        };
        let above = [
            sync_banner::on_phone(&state.sync, state.session_expired, cx)
                .map(IntoElement::into_any_element),
            crate::views::phone_call_bar(&self.state, cx),
        ];
        let above = above.into_iter().flatten();
        #[cfg(target_family = "wasm")]
        let above = above.chain(crate::views::browser_hint::pill(state, window, cx));
        let above = above.collect();
        v_flex()
            .relative()
            .size_full()
            .bg(theme.window)
            .child(div().relative().flex().flex_1().min_h_0().child(tab))
            .child(phone::floating(above, system_bar, cx))
    }

    fn phone_screen(
        &mut self,
        screen: Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let width = phone::width(window);
        let content = match screen {
            Screen::Room => Some(self.phone_room(window, cx)),
            Screen::Page => self.page_view(cx),
            Screen::Call => Some(self.call_view.clone().into_any_element()),
            Screen::Thread => self
                .thread_panel()
                .map(|panel| crate::views::thread_panel::drawer(&panel, cx).into_any_element()),
            Screen::Threads => self
                .thread_list()
                .map(|list| crate::views::thread_list::cached(&list, width).into_any_element()),
            Screen::Members => self.member_panel(width),
        };
        div()
            .size_full()
            .flex()
            .overflow_hidden()
            // Only messages lie on the deepest colour.
            .bg(match screen {
                Screen::Page | Screen::Members => theme.window,
                _ => theme.background,
            })
            .children(content)
            .into_any_element()
    }

    /// The messages under the bar with the room's name, and between them the call one is in or
    /// could join here.
    fn phone_room(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(room) = self.state.read(cx).selected_room().cloned() else {
            return div().into_any_element();
        };
        if let Some(room) = self.phone_room_on_glass(&room, window, cx) {
            return room;
        }
        let bar = self.render_header(&room, false, true, false, cx);
        v_flex()
            .size_full()
            .child(bar)
            .children(crate::views::chat_call_strip(&self.state, &room, cx))
            .child(self.render_messages(window, cx))
            .into_any_element()
    }

    /// The messages over the whole screen, and what is around them elsewhere floating over them in
    /// the glass of the system. `None` where it has none.
    fn phone_room_on_glass(
        &self,
        room: &RoomSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let glass = ComposerGlass {
            field: phone::glass::pane("composer", Some(TOUCH_TARGET / 2.), window, cx)?,
            mode: phone::glass::pane(
                "composer-mode",
                Some(crate::views::message_actions::PHONE_BAR_CORNER),
                window,
                cx,
            )?,
        };
        let header = self.render_glass_header(room, window, cx)?;
        let strip = crate::views::chat_call_strip(&self.state, room, cx);
        let composer = match self.render_room_bar(cx) {
            Some(bar) => on_glass(glass.field, bar),
            None => self
                .render_composer(Some(glass), window, cx)
                .into_any_element(),
        };
        // As high as they were drawn last. The keyboard moves in every frame, and is known already.
        let home = phone::insets().bottom;
        let (top, bottom) = self.floating.get();
        self.timeline.update(cx, |timeline, cx| {
            timeline.lie_under(top, bottom + home, cx)
        });
        let measure = |part: fn(&mut (Pixels, Pixels)) -> &mut Pixels, without: Pixels| {
            let floating = self.floating.clone();
            canvas(
                move |bounds, window, _| {
                    let mut now = floating.get();
                    *part(&mut now) = bounds.size.height - without;
                    if floating.replace(now) != now {
                        window.on_next_frame(|window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        let theme = cx.theme().clone();
        let veil = |angle| {
            gpui::linear_gradient(
                angle,
                gpui::linear_color_stop(theme.background.opacity(0.), 0.),
                gpui::linear_color_stop(theme.background.opacity(0.9), 1.),
            )
        };
        Some(
            div()
                .relative()
                .size_full()
                .child(
                    div().size_full().flex().child(
                        self.timeline
                            .clone()
                            .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
                    ),
                )
                .child(
                    v_flex()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .bg(veil(0.))
                        .child(measure(|floating| &mut floating.0, px(0.)))
                        .child(header)
                        .children(strip),
                )
                .child(
                    v_flex()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .bg(veil(180.))
                        .child(measure(|floating| &mut floating.1, home))
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(0.))
                                .child(self.timeline.read(cx).typing_pill()),
                        )
                        .child(composer),
                )
                .into_any_element(),
        )
    }

    /// A screen follows the finger, a viewer or profile just closes. Whether the swipe is ours.
    fn on_back_gesture(
        &mut self,
        event: &BackGestureEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let top = back(self.open_over_lists(cx));
        // A sheet or menu is answered first; a swipe does not close it.
        if phone::is_covered() || top.is_none() {
            return false;
        }
        match event.phase {
            BackGesturePhase::Started | BackGesturePhase::Progressed => {
                if matches!(top, Some(Back::Screen(_))) {
                    self.nav.swipe(event.progress, Instant::now());
                }
            }
            BackGesturePhase::Cancelled => self.nav.stay(Instant::now()),
            BackGesturePhase::Committed => self.go_back(window, cx),
        }
        cx.notify();
        true
    }

    /// Takes the cursor out of any text field, and with it the keyboard off the screen.
    pub(crate) fn leave_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    /// Closes the topmost thing over the lists.
    pub(crate) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match back(self.open_over_lists(cx)) {
            Some(Back::Search) => self.toggle_quick_search(window, cx),
            Some(Back::Viewer) => {
                if let Some(viewer) = &self.viewer {
                    // It is gone once it has flown back.
                    viewer.update(cx, |viewer, cx| viewer.close(cx));
                }
                self.text_viewer = None;
                self.pdf_viewer = None;
            }
            Some(Back::Profile) => self.profile_card = None,
            Some(Back::Screen(_)) => {
                // The keyboard goes with the screen, which stays open until it has slid out.
                self.leave_fields(window, cx);
                self.nav.leave(Instant::now());
            }
            None => {}
        }
        cx.notify();
    }

    /// Back or forward through where the user has been, on a computer and a
    /// tablet. What lies over the rooms to look at is closed first.
    pub(crate) fn travel(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A phone has its own way back.
        if self.state.read(cx).phone {
            return;
        }
        match back(self.open_over_lists(cx)) {
            Some(Back::Search | Back::Viewer | Back::Profile) => {
                if direction == Direction::Back {
                    self.go_back(window, cx);
                }
            }
            _ => self
                .state
                .update(cx, |state, cx| state.travel(direction, cx)),
        }
    }

    /// Closes what was opened to look at, for a room that opens by itself.
    /// Dialogs stay: something may be written in them.
    pub(crate) fn close_what_covers_rooms(&mut self, cx: &mut Context<Self>) {
        self.quick_search = None;
        self.viewer = None;
        self.text_viewer = None;
        self.pdf_viewer = None;
        self.profile_card = None;
        cx.notify();
    }

    fn close_top_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = screens(self.open_over_lists(cx));
        match open.last() {
            Some(Screen::Members) => self
                .state
                .update(cx, |state, cx| state.set_show_members(false, cx)),
            // A thread opened from the list of them goes back to it.
            Some(Screen::Thread) => self.dismiss_thread(cx),
            Some(Screen::Threads) => self.message_ui.thread_list = None,
            Some(Screen::Call) => self
                .state
                .update(cx, |state, cx| state.close_call_screen(cx)),
            Some(Screen::Page | Screen::Room) => {
                self.state.update(cx, |state, cx| state.go_back(cx))
            }
            None => {}
        }
        self.leave_fields(window, cx);
        cx.notify();
    }
}
