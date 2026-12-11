//! Message search: a page with a search field, the filter row of the previous
//! client (Home or a space, Global, picked rooms, order) and the results
//! grouped by room, each with an "Open" button that shows the message in its
//! room. The rules are in [`crate::search_model`]; this view sends the
//! queries and draws the answers.

use std::collections::HashMap;

use diddy_core::{RoomSenders, RoomSummary, SearchHit, SearchOrder};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, ElementId, Entity, Focusable, FontWeight, HighlightStyle, Pixels,
    Point, ScrollHandle, StyledText, Window, anchored, deferred, div, px,
};

use super::page_kit::{
    Tone, card, chip, field_label, hero, note, page_body, page_column, page_header, pill,
    section_title,
};
use crate::components::{
    Avatar, Button, ContextMenu, InputEvent, Spinner, TextInput, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::search_model::{
    ENCRYPTED_NOTE, NO_ROOMS_TEXT, SearchFilter, SearchList, SearchRequest, SearchScope,
    SearchStatus, base_label, match_ranges, no_results_text, order_label, results_title,
    room_choices, rooms_to_search,
};
use crate::sender_model::sender_color;
use crate::settings;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};
use crate::timeline_model::local_message_time_label;

/// More results are asked for when the end of the list is this close.
const LOAD_MORE_WITHIN: Pixels = px(400.);

pub struct MessageSearchView {
    state: Entity<AppState>,
    scope: SearchScope,
    term: Entity<TextInput>,
    filter: SearchFilter,
    list: SearchList,
    scroll: ScrollHandle,
    /// Where the order menu is open.
    order_menu: Option<Point<Pixels>>,
    /// The "Select Rooms" popover, while open.
    picker: Option<RoomPicker>,
    /// The power tags of the rooms with results, for the colour of the
    /// senders' names; empty until a room's have loaded.
    senders: HashMap<String, RoomSenders>,
}

/// The rooms being picked before "Save" applies them.
struct RoomPicker {
    position: Point<Pixels>,
    filter: Entity<TextInput>,
    selected: Vec<String>,
}

impl MessageSearchView {
    pub fn new(scope: SearchScope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let filter = {
            let state = state.read(cx);
            SearchFilter::for_scope(&scope, &state.rail, &state.rooms, &state.spaces)
        };
        let term = cx.new(|cx| TextInput::new(window, cx).placeholder("Search for keyword"));
        cx.subscribe(&term, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.search(cx),
            InputEvent::PressEscape => this.state.update(cx, |state, cx| state.close_page(cx)),
            _ => {}
        })
        .detach();
        term.focus_handle(cx).focus(window, cx);
        Self {
            state,
            scope,
            term,
            filter,
            list: SearchList::default(),
            scroll: ScrollHandle::new(),
            order_menu: None,
            picker: None,
            senders: HashMap::new(),
        }
    }

    /// What the page was opened for; another scope makes a new page.
    pub fn scope(&self) -> &SearchScope {
        &self.scope
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let rooms = {
            let state = self.state.read(cx);
            rooms_to_search(&self.filter, &state.rooms, &state.spaces)
        };
        let term = self.term.read(cx).value().to_owned();
        let request = self.list.search(&term, rooms, self.filter.order);
        self.scroll.scroll_to_item(0);
        match request {
            Some(request) => self.send(request, cx),
            None => cx.notify(),
        }
    }

    /// Runs the search again after a filter changed, if there was one.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.list.status() == &SearchStatus::Idle {
            cx.notify();
        } else {
            self.search(cx);
        }
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.term
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.list.search("", None, self.filter.order);
        cx.notify();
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

    fn send(&mut self, request: SearchRequest, cx: &mut Context<Self>) {
        let response = self.state.read(cx).core().search_messages(request.query);
        let generation = request.generation;
        cx.spawn(async move |this, cx| {
            let result = response.await.map_err(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                if this.list.apply(generation, result) {
                    this.load_senders(cx);
                    if this.list.wants_more_now() {
                        this.load_more(cx);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Asks once for the power tags of every room in the results.
    fn load_senders(&mut self, cx: &mut Context<Self>) {
        let mut rooms: Vec<String> = Vec::new();
        for hit in self.list.hits() {
            if !self.senders.contains_key(&hit.room_id) && !rooms.contains(&hit.room_id) {
                rooms.push(hit.room_id.clone());
            }
        }
        for room_id in rooms {
            // An empty entry marks the room as asked for.
            self.senders.insert(room_id.clone(), RoomSenders::default());
            let request = self.state.read(cx).core().room_senders(room_id.clone());
            cx.spawn(async move |this, cx| match request.await {
                Ok(senders) => {
                    this.update(cx, |this, cx| {
                        this.senders.insert(room_id, senders);
                        cx.notify();
                    })
                    .ok();
                }
                Err(err) => tracing::warn!("loading the senders of {room_id} failed: {err:#}"),
            })
            .detach();
        }
    }

    fn set_global(&mut self, global: bool, cx: &mut Context<Self>) {
        if self.filter.global != global {
            self.filter.global = global;
            self.refresh(cx);
        }
    }

    fn set_order(&mut self, order: SearchOrder, cx: &mut Context<Self>) {
        self.order_menu = None;
        if self.filter.order != order {
            self.filter.order = order;
            self.refresh(cx);
        } else {
            cx.notify();
        }
    }

    fn remove_room(&mut self, room_id: &str, cx: &mut Context<Self>) {
        self.filter.toggle_room(room_id);
        self.refresh(cx);
    }

    fn open_picker(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let filter = cx.new(|cx| TextInput::new(window, cx).placeholder("Search"));
        cx.observe(&filter, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if event == &InputEvent::PressEscape {
                this.picker = None;
                cx.notify();
            }
        })
        .detach();
        filter.focus_handle(cx).focus(window, cx);
        self.picker = Some(RoomPicker {
            position,
            filter,
            selected: self.filter.rooms.clone(),
        });
        cx.notify();
    }

    fn save_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker.take() {
            self.filter.rooms = picker.selected;
            self.refresh(cx);
        }
    }

    fn open_hit(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        let (room_id, event_id) = (hit.room_id.clone(), hit.event_id.clone());
        self.state
            .update(cx, |state, cx| state.open_event(room_id, event_id, cx));
    }

    fn render_search_field(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let active = !self.list.term().is_empty();
        let loading = self.list.status() == &SearchStatus::Loading && self.list.hits().is_empty();
        // One field with a pill at its end, like the previous client's
        // `SearchInput`: "Enter" before a search, "Clear ×" after one.
        let action = if active {
            let hover = theme.secondary_hover;
            h_flex()
                .id("message-search-clear")
                .flex_none()
                .h(px(28.))
                .px(px(10.))
                .gap(px(4.))
                .rounded_full()
                .bg(theme.secondary)
                .border_1()
                .border_color(theme.secondary_line)
                .text_size(px(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .child("Clear")
                .child(icon(Icon::Cross, px(12.)))
                .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx)))
        } else {
            let hover = theme.primary_container.opacity(0.85);
            h_flex()
                .id("message-search-enter")
                .flex_none()
                .h(px(28.))
                .px(px(10.))
                .rounded_full()
                .bg(theme.primary_container)
                .border_1()
                .border_color(theme.primary.opacity(0.4))
                .text_color(theme.primary_on_container)
                .text_size(px(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .child("Enter")
                .on_click(cx.listener(|this, _, _, cx| this.search(cx)))
        };
        v_flex()
            .gap(px(4.))
            .child(field_label("Search", theme))
            .child(
                h_flex()
                    .h(px(48.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(12.))
                    .rounded(radius::CONTROL)
                    .bg(theme.input_background)
                    .border_1()
                    .border_color(theme.input_border)
                    .child(if loading {
                        Spinner::new().size(px(18.)).into_any_element()
                    } else {
                        icon(Icon::Search, px(18.)).into_any_element()
                    })
                    .child(div().flex_1().min_w_0().child(self.term.clone()))
                    .child(action),
            )
            .into_any_element()
    }

    fn render_filters(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let base = base_label(&self.filter.base, &state.spaces).to_owned();
        let picked: Vec<(String, String)> = self
            .filter
            .rooms
            .iter()
            .filter_map(|id| {
                let room = state.rooms.iter().find(|room| &room.id == id)?;
                Some((id.clone(), room.title().to_owned()))
            })
            .collect();
        let global = self.filter.global;
        let order = self.filter.order;
        let divider = div()
            .w(px(1.))
            .h(px(20.))
            .flex_none()
            .bg(theme.foreground.opacity(0.15));
        let room_chips = picked.into_iter().enumerate().map(|(index, (id, name))| {
            let (fill, text) = Tone::Success.colors(theme);
            h_flex()
                .id(ElementId::NamedInteger("search-room".into(), index as u64))
                .flex_none()
                .h(px(28.))
                .pl(px(8.))
                .pr(px(6.))
                .gap(px(4.))
                .rounded_full()
                .bg(fill)
                .text_color(text)
                .text_size(px(font_size::CAPTION))
                .cursor_pointer()
                .child(icon(Icon::Hash, px(14.)))
                .child(div().max_w(px(180.)).truncate().child(name))
                .child(icon(Icon::Cross, px(14.)))
                .on_click(cx.listener(move |this, _, _, cx| this.remove_room(&id, cx)))
                .into_any_element()
        });
        v_flex()
            .gap(px(4.))
            .child(field_label("Filter", theme))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        chip("search-base", base, !global, Tone::Success, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.set_global(false, cx))),
                    )
                    .child(
                        chip("search-global", "Global", global, Tone::Success, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.set_global(true, cx))),
                    )
                    .child(divider)
                    .children(room_chips)
                    .child(
                        pill("search-select-rooms", theme)
                            .pl(px(8.))
                            .child(icon(Icon::PlusCircle, px(16.)))
                            .child("Select Rooms")
                            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                                this.open_picker(event.position(), window, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        pill("search-order", theme)
                            .pr(px(8.))
                            .child(order_label(order))
                            .child(icon(Icon::Sort, px(12.)))
                            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                                this.order_menu = Some(event.position());
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_group(
        &self,
        index: usize,
        room_id: &str,
        hits: &[SearchHit],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let legacy = settings::store(cx)
            .read(cx)
            .settings()
            .legacy_username_color;
        let senders = self.senders.get(room_id);
        let state = self.state.read(cx);
        let room = state.rooms.iter().find(|room| room.id == room_id).cloned();
        let name = room
            .as_ref()
            .map_or_else(|| room_id.to_owned(), |room| room.title().to_owned());
        let marks = self.list.marks();
        // The previous client's soft accent mark.
        let mark = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.3)),
            ..Default::default()
        };
        let open_hover = theme.secondary_hover;
        let cards: Vec<AnyElement> = hits
            .iter()
            .enumerate()
            .map(|(row, hit)| {
                let ranges = match_ranges(&hit.snippet, marks.iter().copied());
                let text = StyledText::new(hit.snippet.clone())
                    .with_highlights(ranges.into_iter().map(|range| (range, mark)));
                // As in the previous client's `SearchResultGroup`: the tag
                // colour, the hashed one only with the legacy setting.
                let tag = senders.map(|senders| senders.tag_of(&hit.sender_id));
                let color = sender_color(
                    &hit.sender_id,
                    state.profile(&hit.sender_id),
                    tag.as_ref().and_then(|tag| tag.color.as_deref()),
                    legacy,
                    theme,
                )
                .unwrap_or(theme.foreground);
                let target = hit.clone();
                card(theme)
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                Avatar::new(hit.sender_name.clone())
                                    .seed(hit.sender_id.clone())
                                    .image(
                                        state
                                            .profile(&hit.sender_id)
                                            .and_then(|profile| profile.avatar_url.clone()),
                                    )
                                    .person()
                                    .size(px(32.)),
                            )
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(color)
                                            .child(hit.sender_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(font_size::CAPTION))
                                            .text_color(theme.muted_foreground)
                                            .child(local_message_time_label(hit.timestamp_ms)),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .id(ElementId::NamedInteger(
                                        "search-open".into(),
                                        (index * 1000 + row) as u64,
                                    ))
                                    .flex_none()
                                    .h(px(22.))
                                    .px(px(10.))
                                    .rounded_full()
                                    .bg(theme.secondary)
                                    .border_1()
                                    .border_color(theme.secondary_line)
                                    .text_size(px(font_size::CAPTION))
                                    .cursor_pointer()
                                    .hover(move |el| el.bg(open_hover))
                                    .child("Open")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_hit(&target, cx)
                                    })),
                            ),
                    )
                    .child(div().pl(px(40.)).text_size(px(font_size::BODY)).child(text))
                    .into_any_element()
            })
            .collect();
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(room_avatar(room.as_ref(), &name, room_id, theme))
                    .child(section_title(name).truncate()),
            )
            .child(v_flex().gap(px(4.)).children(cards))
            .into_any_element()
    }

    fn render_results(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let term = self.list.term().to_owned();
        match self.list.status() {
            SearchStatus::Idle => {
                return hero(
                    Icon::Message,
                    "Search Messages",
                    "Find helpful messages in your community by searching with related keywords.",
                    theme,
                );
            }
            SearchStatus::End if self.list.hits().is_empty() => {
                let state = self.state.read(cx);
                let text = if rooms_to_search(&self.filter, &state.rooms, &state.spaces).is_none() {
                    NO_ROOMS_TEXT.to_owned()
                } else {
                    no_results_text(&term)
                };
                return note(Tone::Warning, theme)
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(icon(Icon::Info, px(16.)))
                            .child(text),
                    )
                    .into_any_element();
            }
            SearchStatus::Loading if self.list.hits().is_empty() => {
                return h_flex()
                    .justify_center()
                    .py(px(32.))
                    .child(Spinner::new())
                    .into_any_element();
            }
            _ => {}
        }
        let hits = self.list.hits().to_vec();
        let groups: Vec<AnyElement> = self
            .list
            .groups()
            .into_iter()
            .enumerate()
            .map(|(index, group)| {
                self.render_group(index, &group.room_id, &hits[group.hits], theme, cx)
            })
            .collect();
        let end: Option<AnyElement> = match self.list.status() {
            SearchStatus::Loading => Some(
                h_flex()
                    .justify_center()
                    .py(px(16.))
                    .child(Spinner::new())
                    .into_any_element(),
            ),
            SearchStatus::More => Some(
                h_flex()
                    .justify_center()
                    .child(
                        Button::new("search-more", "Load more")
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                    )
                    .into_any_element(),
            ),
            SearchStatus::Failed(error) => Some(
                note(Tone::Critical, theme)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Search failed"),
                    )
                    .child(error.clone())
                    .child(
                        h_flex().child(
                            Button::new("search-retry", "Retry")
                                .secondary()
                                .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                        ),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };
        v_flex()
            .gap(px(12.))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(section_title(results_title(&term)))
                    .child(div().h(px(1.)).bg(theme.border)),
            )
            .child(v_flex().gap(px(20.)).children(groups))
            .children(end)
            .into_any_element()
    }

    fn render_order_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.order_menu?;
        let view = cx.weak_entity();
        let menu = ContextMenu::new(position, move |_, cx| {
            view.update(cx, |this, cx| {
                this.order_menu = None;
                cx.notify();
            })
            .ok();
        });
        let mut menu = menu;
        for order in [SearchOrder::Recent, SearchOrder::Relevance] {
            let view = cx.weak_entity();
            menu = menu.item(order_label(order), None, false, move |_, _, cx| {
                view.update(cx, |this, cx| this.set_order(order, cx)).ok();
            });
        }
        Some(menu)
    }

    fn render_picker(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let state = self.state.read(cx);
        let wanted = picker.filter.read(cx).value().trim().to_lowercase();
        let choices: Vec<RoomSummary> = room_choices(&self.filter, &state.rooms, &state.spaces)
            .into_iter()
            .filter(|room| wanted.is_empty() || room.title().to_lowercase().contains(&wanted))
            .cloned()
            .collect();
        let rows: Vec<AnyElement> = choices
            .iter()
            .enumerate()
            .map(|(index, room)| {
                let selected = picker.selected.contains(&room.id);
                let id = room.id.clone();
                h_flex()
                    .id(ElementId::NamedInteger("search-pick".into(), index as u64))
                    .h(px(36.))
                    .flex_none()
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(radius::CONTROL)
                    .cursor_pointer()
                    .when(selected, |el| {
                        let (fill, text) = Tone::Success.colors(theme);
                        el.bg(fill).text_color(text)
                    })
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .child(room_avatar(Some(room), room.title(), &room.id, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(room.title().to_owned()),
                    )
                    .children(selected.then(|| icon(Icon::Check, px(16.))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(picker) = this.picker.as_mut() {
                            if let Some(at) = picker.selected.iter().position(|r| r == &id) {
                                picker.selected.remove(at);
                            } else {
                                picker.selected.push(id.clone());
                            }
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let count = picker.selected.len();
        let title = if wanted.is_empty() {
            "Rooms".to_owned()
        } else {
            format!("Rooms for \"{wanted}\"")
        };
        let body = v_flex()
            .id("search-picker")
            .occlude()
            .w(px(300.))
            .max_h(px(420.))
            .p(px(8.))
            .gap(px(8.))
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.foreground)
            .text_size(px(font_size::BODY))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.picker = None;
                cx.notify();
            }))
            .child(field_label("Search", theme))
            .child(
                div()
                    .h(px(36.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(radius::CONTROL)
                    .bg(theme.input_background)
                    .border_1()
                    .border_color(theme.input_border)
                    .child(picker.filter.clone()),
            )
            .child(field_label(title, theme))
            .child(
                v_flex()
                    .id("search-picker-rooms")
                    .flex_1()
                    .min_h(px(0.))
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .gap(px(2.))
                    .children(rows)
                    .when(choices.is_empty(), |el| {
                        el.child(
                            div()
                                .p(px(16.))
                                .text_center()
                                .text_color(theme.muted_foreground)
                                .child("No match found!"),
                        )
                    }),
            )
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(
                        Button::new(
                            "search-picker-save",
                            if count > 0 {
                                format!("Save ({count})")
                            } else {
                                "Save".to_owned()
                            },
                        )
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.save_picker(cx))),
                    )
                    .child(
                        Button::new("search-picker-clear", "Deselect All")
                            .ghost()
                            .disabled(count == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(picker) = this.picker.as_mut() {
                                    picker.selected.clear();
                                    cx.notify();
                                }
                            })),
                    ),
            );
        Some(
            deferred(
                anchored()
                    .position(picker.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(body),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// The room's picture, or the icon of its kind.
fn room_avatar(room: Option<&RoomSummary>, name: &str, room_id: &str, theme: &Theme) -> AnyElement {
    match room {
        Some(room) if room.is_direct || room.avatar_url.is_some() => Avatar::new(name.to_owned())
            .seed(
                room.dm_user_id
                    .clone()
                    .unwrap_or_else(|| room_id.to_owned()),
            )
            .image(room.avatar_url.clone())
            .tinted()
            .radius(radius::CONTROL)
            .size(px(24.))
            .into_any_element(),
        _ => div()
            .size(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .bg(theme.foreground.opacity(0.07))
            .child(icon(
                match room.map(|room| (room.is_encrypted, room.is_public)) {
                    Some((_, true)) => Icon::HashGlobe,
                    Some((true, false)) => Icon::HashLock,
                    _ => Icon::Hash,
                },
                px(14.),
            ))
            .into_any_element(),
    }
}

impl Render for MessageSearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // Near the end of the results the next page is asked for.
        let offset = self.scroll.offset().y;
        let max = self.scroll.max_offset().y;
        if self.list.status() == &SearchStatus::More && max + offset < LOAD_MORE_WITHIN {
            cx.defer_in(window, |this, _, cx| this.load_more(cx));
        }
        let header = page_header(Icon::Search, "Message Search", cx);
        let column = page_column()
            .gap(px(24.))
            .child(
                v_flex()
                    .gap(px(12.))
                    .child(self.render_search_field(&theme, cx))
                    .child(self.render_filters(&theme, cx))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .text_size(px(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(icon(Icon::Lock, px(14.)))
                            .child(ENCRYPTED_NOTE),
                    ),
            )
            .child(self.render_results(&theme, cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(
                page_body("message-search-body")
                    .track_scroll(&self.scroll)
                    .child(column),
            )
            .children(self.render_order_menu(cx))
            .children(self.render_picker(&theme, cx))
    }
}
