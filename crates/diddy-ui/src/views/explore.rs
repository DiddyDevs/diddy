//! Explore: the public room directory of the user's server, or of one they
//! name, with search and joining.

use std::collections::HashSet;
use std::time::Duration;

use diddy_core::{PublicRoom, SessionState};
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, Focusable, FontWeight, SharedString, UniformListScrollHandle,
    Window, div, px, uniform_list,
};

use super::listing::{Listing, listing_row, note_row};
use super::sidebar::HEADER_HEIGHT;
use crate::components::{Button, InputEvent, Spinner, TextInput, h_flex, icon, v_flex};
use crate::explore_model::{DirectoryList, ListStatus, PageRequest, member_count_label};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, radius};

/// How long the search field has to be quiet before the server is asked.
const SEARCH_DELAY: Duration = Duration::from_millis(400);

pub struct ExploreView {
    state: Entity<AppState>,
    term: Entity<TextInput>,
    server: Entity<TextInput>,
    list: DirectoryList,
    scroll: UniformListScrollHandle,
    /// IDs of the rooms being joined.
    joining: HashSet<String>,
    join_error: Option<SharedString>,
    /// Bumped on every edit; a delayed search only runs if it is still current.
    edits: u64,
}

impl ExploreView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        // Join buttons turn into "Open" when the room list changes.
        cx.observe(&state, |_, _, cx| cx.notify()).detach();

        let own_server = match &state.read(cx).session {
            SessionState::LoggedIn { user_id, .. } => user_id
                .split_once(':')
                .map_or_else(String::new, |(_, server)| server.to_owned()),
            _ => String::new(),
        };
        let term = cx.new(|cx| TextInput::new(window, cx).placeholder("Search public rooms"));
        let server = cx.new(|cx| TextInput::new(window, cx).placeholder(own_server));
        for input in [&term, &server] {
            cx.subscribe(input, |this, input, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.search(cx),
                InputEvent::PressEscape => this.state.update(cx, |state, cx| state.close_page(cx)),
                // A half-typed server name is not worth a request.
                InputEvent::Change if input == this.term => this.search_soon(cx),
                _ => {}
            })
            .detach();
        }
        term.focus_handle(cx).focus(window, cx);

        let mut this = Self {
            state,
            term,
            server,
            list: DirectoryList::default(),
            scroll: UniformListScrollHandle::new(),
            joining: HashSet::new(),
            join_error: None,
            edits: 0,
        };
        this.search(cx);
        this
    }

    /// Lists the public rooms of `server` (the profile card's "Explore
    /// Community").
    pub fn show_server(&mut self, server: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.server.update(cx, |input, cx| {
            input.set_value(server.to_owned(), window, cx)
        });
        self.search(cx);
    }

    fn search_soon(&mut self, cx: &mut Context<Self>) {
        self.edits += 1;
        let edits = self.edits;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            this.update(cx, |this, cx| {
                let term = this.term.read(cx).value().trim();
                if this.edits == edits && term != this.list.query().term {
                    this.search(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.edits += 1;
        self.join_error = None;
        let request = self
            .list
            .search(self.server.read(cx).value(), self.term.read(cx).value());
        self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.send(request, cx);
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.list.load_more() {
            self.send(request, cx);
        }
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.list.retry() {
            self.send(request, cx);
        }
    }

    fn send(&mut self, request: PageRequest, cx: &mut Context<Self>) {
        let response = self.state.read(cx).core().public_rooms(request.query);
        let generation = request.generation;
        cx.spawn(async move |this, cx| {
            let result = response.await.map_err(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                if this.list.apply(generation, result) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn join(&mut self, room: PublicRoom, cx: &mut Context<Self>) {
        if !self.joining.insert(room.room_id.clone()) {
            return;
        }
        self.join_error = None;
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .join_room_at(room.address.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.joining.remove(&room.room_id);
                if let Err(err) = result {
                    this.join_error = Some(format!("{}: {err:#}", room.title()).into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_room(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let room = &self.list.rooms()[index];
        let state = self.state.read(cx);
        let id = ElementId::Name(format!("explore-{}", room.room_id).into());
        let button = if state.is_joined(&room.room_id) {
            let room_id = room.room_id.clone();
            Button::new(id, "Open").on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state
                    .update(cx, |state, cx| state.reveal_room(room_id, cx));
            }))
        } else if room.invite_only {
            Button::new(id, "Invite only").disabled(true)
        } else {
            let target = room.clone();
            Button::new(id, "Join")
                .primary()
                .loading(self.joining.contains(&room.room_id))
                .on_click(cx.listener(move |this, _, _, cx| this.join(target.clone(), cx)))
        };
        let members = member_count_label(room.member_count);
        let detail = match (&room.alias, &room.name) {
            // Without a name the address is already the title.
            (Some(alias), Some(_)) => format!("{alias} · {members}"),
            _ => members,
        };
        listing_row(
            Listing {
                id: room.room_id.clone().into(),
                title: room.title().to_owned().into(),
                avatar_url: room.avatar_url.clone(),
                badges: room.is_space.then_some("Space").into_iter().collect(),
                detail: detail.into(),
                topic: room.topic.clone().into(),
            },
            0,
            cx,
        )
        .child(button)
        .into_any_element()
    }

    /// The row below the rooms: loading, an error, or that there are none.
    fn render_end(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        match self.list.status() {
            ListStatus::Loading => note_row().child(Spinner::new()),
            ListStatus::More => note_row().child(
                Button::new("explore-more", "Load more")
                    .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
            ),
            ListStatus::Failed(error) => note_row()
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(error.clone()),
                )
                .child(
                    Button::new("explore-retry", "Retry")
                        .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                ),
            ListStatus::End => note_row()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(if self.list.rooms().is_empty() {
                    "No rooms found."
                } else {
                    "No more rooms."
                }),
        }
        .into_any_element()
    }
}

impl Render for ExploreView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let count = self.list.rooms().len() + 1;
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(font_size::CALLOUT))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Explore public rooms"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("explore-close")
                            .size(px(36.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(radius::CONTROL)
                            .cursor_pointer()
                            .hover(|el| el.bg(theme.list_hover))
                            .child(icon(Icon::Cross, px(20.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |state, cx| state.close_page(cx))
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .p_3()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.term.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("on"),
                    )
                    .child(div().w(px(180.)).flex_none().child(self.server.clone()))
                    .child(
                        Button::new("explore-search", "Search")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
                    ),
            )
            .children(self.join_error.clone().map(|error| {
                div()
                    .flex_none()
                    .px_4()
                    .pb_2()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(error)
            }))
            .child(
                uniform_list(
                    "explore-rooms",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                        if this.list.wants_more(range.end) {
                            // Not while the list is being laid out.
                            cx.defer_in(window, |this, _, cx| this.load_more(cx));
                        }
                        range
                            .map(|index| {
                                if index < this.list.rooms().len() {
                                    this.render_room(index, cx)
                                } else {
                                    this.render_end(cx)
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1(),
            )
    }
}
