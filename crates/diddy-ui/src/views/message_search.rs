//! Message search: a page with a search field, one row of filters (Home or a
//! space, Global, picked rooms, order) and the results grouped by room; a
//! click on a result shows the message in its room. An encrypted room on its
//! own is searched on this device, stretch by stretch of its history; each shows
//! its results before the next is there. The rules are in
//! [`crate::search_model`]; this view sends the queries and draws the answers.

use std::collections::HashMap;

use diddy_core::search::HistoryTrail;
use diddy_core::{RoomSenders, RoomSummary, SearchHit, SearchOrder};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, Entity, Focusable, FontWeight, Global, HighlightStyle,
    Pixels, Point, ScrollHandle, StyledText, Task, Window, anchored, deferred, div, px,
};

use super::page_kit::{
    Tone, chip, error_state, field_label, list_card, list_row, note, page_body, page_column,
    page_header, pill, room_avatar, search_field, section_title, skeleton_rows,
};
use super::trust_mark;
use crate::components::bounce::bounce;
use crate::components::sheet::PopoverSheet;
use crate::components::{
    Avatar, Button, ContextMenu, EmptyState, IconButton, IconButtonSize, InputEvent, TextInput,
    h_flex, icon, kbd, v_flex, virtual_rows,
};
use crate::icons::Icon;
use crate::load_more_model::{Paging, remaining_below, should_load_more};
use crate::name_search::folded;
use crate::native::FieldKind;
use crate::search_model::{
    ENCRYPTED_NOTE, Handoff, NO_ROOMS_TEXT, PRIVATE_NOTE, SearchFilter, SearchList, SearchRequest,
    SearchScope, SearchStatus, base_label, escape_clears, is_private, match_ranges,
    no_results_text, order_label, picker_rows, results_title, rooms_to_search, searched_back_to,
    undecrypted_text,
};
use crate::sender_model::sender_color;
use crate::settings;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::timeline_model::{local_date_label, local_header_time_label};

// Match the trimming in SearchList::search. Retry must never submit a draft.
fn retry_matches(input: &str, list: &SearchList) -> bool {
    input.trim() == list.term()
}

fn retry_request(input: &str, list: &mut SearchList) -> Option<SearchRequest> {
    // The field may have changed since the button was drawn.
    if !retry_matches(input, list) {
        return None;
    }
    list.retry()
}

/// Height of a row of "Select Rooms".
const PICK_ROW: f32 = 36.;

/// A term to search everywhere for, left for the page of Home by the quick
/// switcher.
#[derive(Default)]
pub struct PendingSearch(Handoff);

impl Global for PendingSearch {}

impl PendingSearch {
    pub fn set(term: String, cx: &mut App) {
        cx.set_global(Self(Handoff::of(term)));
    }
}

pub struct MessageSearchView {
    timeline: Entity<super::timeline::TimelineView>,
    state: Entity<AppState>,
    scope: SearchScope,
    term: Entity<TextInput>,
    filter: SearchFilter,
    list: SearchList,
    /// The private search under way. Dropping it ends its requests.
    history: Option<Task<()>>,
    /// What its rounds hand on to the next, also after a click on "Search older messages".
    trail: HistoryTrail,
    scroll: ScrollHandle,
    /// Only one menu can cover the results at a time.
    menu: Option<(FilterMenu, Point<Pixels>)>,
    /// The "Select Rooms" popover, while open.
    picker: Option<RoomPicker>,
    /// The power tags of the rooms with results, for the colour of the
    /// senders' names; empty until a room's have loaded.
    senders: HashMap<String, RoomSenders>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterMenu {
    Scope,
    Order,
}

/// A room overrides Home and Global. Show the effective scope, even when
/// some of the rooms selected earlier are no longer joined.
fn scope_title(base: &str, global: bool, picked: &[(String, String)]) -> String {
    match picked {
        [] if global => diddy_i18n::t!("Global").to_owned(),
        [] => base.to_owned(),
        [(_, name)] => name.clone(),
        many => format!("{} ({})", diddy_i18n::t!("Rooms"), many.len()),
    }
}

fn sort_title(order: SearchOrder, phone: bool) -> &'static str {
    if phone && order == SearchOrder::Recent {
        diddy_i18n::t!("Newest")
    } else {
        order_label(order)
    }
}

/// The rooms being picked before "Save" applies them.
struct RoomPicker {
    position: Point<Pixels>,
    filter: Entity<TextInput>,
    selected: Vec<String>,
    scroll: ScrollHandle,
    choices: Choices,
}

/// The rooms the popover lists, kept until what they were picked from changes:
/// finding them in every frame is work for every room of the account.
#[derive(Default)]
struct Choices {
    /// The filter text, the search filter and the revision of the rooms.
    of: Option<(String, SearchFilter, u64)>,
    /// Indices into the rooms of that revision.
    rows: Vec<usize>,
}

impl MessageSearchView {
    pub fn new(
        scope: SearchScope,
        timeline: Entity<super::timeline::TimelineView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Profile(_))
        });
        let filter = {
            let state = state.read(cx);
            SearchFilter::for_scope(&scope, &state.rail, &state.rooms, &state.spaces)
        };
        let term = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search for keyword"))
                .bare(true)
        });
        cx.subscribe_in(
            &term,
            window,
            |this, term, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.search(cx),
                InputEvent::PressEscape => {
                    if escape_clears(term.read(cx).value(), this.list.term()) {
                        this.clear(window, cx);
                    } else {
                        this.state.update(cx, |state, cx| state.close_page(cx));
                    }
                }
                _ => {}
            },
        )
        .detach();
        // The clear button comes and goes with the text.
        cx.observe(&term, |_, _, cx| cx.notify()).detach();
        cx.observe_global_in::<PendingSearch>(window, |this, window, cx| {
            this.take_pending(window, cx)
        })
        .detach();
        term.focus_handle(cx).focus(window, cx);
        let mut view = Self {
            timeline,
            state,
            scope,
            term,
            filter,
            list: SearchList::default(),
            history: None,
            trail: HistoryTrail::default(),
            scroll: ScrollHandle::new(),
            menu: None,
            picker: None,
            senders: HashMap::new(),
        };
        view.take_pending(window, cx);
        view
    }

    fn take_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut handoff) = cx.try_global::<PendingSearch>().map(|p| p.0.clone()) else {
            return;
        };
        let Some(term) = handoff.take(&self.scope, &mut self.filter, &mut self.picker) else {
            return;
        };
        // Only written back once taken: writing runs the observers again.
        cx.set_global(PendingSearch(handoff));
        self.menu = None;
        self.term
            .update(cx, |input, cx| input.set_value(&term, window, cx));
        self.term.focus_handle(cx).focus(window, cx);
        self.search(cx);
    }

    /// Puts the keyboard into the search field, ready to type another term.
    pub fn focus_term(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.term.update(cx, |input, cx| {
            let all = 0..input.value().len();
            input.select_range(all, window, cx);
        });
        self.term.focus_handle(cx).focus(window, cx);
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
        let all = &self.state.read(cx).rooms;
        let request = self.list.search(&term, rooms, self.filter.order, all);
        self.scroll.set_offset(Point::default());
        match request {
            Some(request) => self.send(request, cx),
            None => {
                self.history = None;
                cx.notify();
            }
        }
    }

    fn change_scope(&mut self, global: bool, cx: &mut Context<Self>) {
        if self.filter.global == global && self.filter.rooms.is_empty() {
            return;
        }
        let state = self.state.read(cx);
        let request = self.list.change_scope(
            &mut self.filter,
            global,
            self.term.read(cx).value(),
            &state.rooms,
            &state.spaces,
        );
        self.finish_refresh(request, cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let request = self.list.refresh(
            &self.filter,
            self.term.read(cx).value(),
            &state.rooms,
            &state.spaces,
        );
        self.finish_refresh(request, cx);
    }

    fn finish_refresh(&mut self, request: Option<SearchRequest>, cx: &mut Context<Self>) {
        if let Some(request) = request {
            self.scroll.set_offset(Point::default());
            self.send(request, cx);
        } else {
            self.history = None;
            cx.notify();
        }
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.term
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.list.search("", None, self.filter.order, &[]);
        self.history = None;
        cx.notify();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.list.load_more() {
            self.send(request, cx);
        }
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = retry_request(self.term.read(cx).value(), &mut self.list) {
            self.send(request, cx);
        }
    }

    /// Whether what the page shows, or would search next, stays on this device.
    fn private_search(&self, cx: &App) -> bool {
        match self.list.status() {
            SearchStatus::Idle => is_private(&self.filter.rooms, &self.state.read(cx).rooms),
            _ => self.list.private(),
        }
    }

    fn send(&mut self, request: SearchRequest, cx: &mut Context<Self>) {
        if request.private {
            self.search_history(request, cx);
            return;
        }
        self.history = None;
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

    /// Searches the history of an encrypted room on this device, in place of the search under
    /// way. What the loaded messages have shows while the older ones are fetched, and then what
    /// each round of them has.
    fn search_history(&mut self, request: SearchRequest, cx: &mut Context<Self>) {
        let SearchRequest {
            generation, query, ..
        } = request;
        let Some(room) = query.rooms.into_iter().next() else {
            return;
        };
        if query.next_batch.is_none() {
            self.trail = HistoryTrail::default();
            let (items, filter) = self.timeline.read(cx).loaded_messages(&room);
            let loaded = diddy_core::search::search_loaded(
                &room,
                items,
                filter,
                &query.term,
                SearchOrder::Recent,
            );
            if self.list.preview(generation, loaded.hits) {
                self.load_senders(cx);
            }
        }
        let core = self.state.read(cx).core().clone();
        let trail = self.trail.clone();
        let (term, first) = (query.term, query.next_batch);
        self.history = Some(cx.spawn(async move |this, cx| {
            let mut from = first;
            loop {
                let round =
                    core.search_history_round(room.clone(), term.clone(), from, trail.clone());
                let result = round.await.map_err(|err| format!("{err:#}"));
                let next = this.update(cx, |this, cx| {
                    if !this.list.apply_history(generation, result) {
                        return None;
                    }
                    this.load_senders(cx);
                    cx.notify();
                    this.list.next_round()
                });
                let Ok(Some(next)) = next else {
                    return;
                };
                from = next.query.next_batch;
            }
        }));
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

    fn set_order(&mut self, order: SearchOrder, cx: &mut Context<Self>) {
        self.menu = None;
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
        let filter = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search"))
                .bare(true)
        });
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
            scroll: ScrollHandle::new(),
            choices: Choices::default(),
        });
        cx.notify();
    }

    fn save_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker.take() {
            self.filter.rooms = picker.selected;
            self.refresh(cx);
        }
    }

    fn open_hit(&mut self, room_id: String, event_id: String, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.open_event(room_id, event_id, cx));
    }

    fn render_search_field(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let filled = !self.term.read(cx).value().is_empty() || !self.list.term().is_empty();
        let trailing = if filled {
            IconButton::new("message-search-clear", Icon::Cross, diddy_i18n::t!("Clear"))
                .size(if theme.cell.is_some() {
                    IconButtonSize::Medium
                } else {
                    IconButtonSize::Small
                })
                .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx)))
                .into_any_element()
        } else {
            kbd("Enter", theme).into_any_element()
        };
        search_field(&self.term, Some(trailing), theme).into_any_element()
    }

    fn render_filters(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        // Searched on this device, the results are always the newest first.
        let sortable = !self.private_search(cx);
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
        if let Some(cell) = theme.cell {
            let scope = scope_title(&base, global, &picked);
            let button = |id: &'static str, menu, glyph, title: String| {
                h_flex()
                    .id(id)
                    .relative()
                    .min_w_0()
                    .min_h(px(crate::phone_model::TOUCH_TARGET))
                    .gap(px(7.))
                    .px(px(12.))
                    .text_size(fs(13.))
                    .text_color(theme.foreground)
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(5.))
                            .bottom(px(5.))
                            .rounded(px(11.))
                            .bg(cell)
                            .child(crate::components::press::rounded_press_mark(
                                px(11.),
                                theme.ghost_active,
                            )),
                    )
                    .child(icon(glyph, px(15.)).color(theme.muted_foreground))
                    .child(div().min_w_0().truncate().child(title))
                    .child(icon(Icon::ChevronBottom, px(14.)).color(theme.muted_foreground))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.menu = Some((menu, event.position()));
                        cx.notify();
                    }))
            };
            return h_flex()
                .w_full()
                .gap(px(8.))
                .child(
                    button("search-scope", FilterMenu::Scope, Icon::Hash, scope)
                        .flex_1()
                        .justify_between(),
                )
                .children(sortable.then(|| {
                    button(
                        "search-order",
                        FilterMenu::Order,
                        Icon::Sort,
                        sort_title(order, true).to_owned(),
                    )
                    .max_w(gpui::relative(0.47))
                }))
                .into_any_element();
        }
        // Picked rooms replace the base and Global.
        let none_picked = picked.is_empty();
        let room_chips = picked.into_iter().enumerate().map(|(index, (id, name))| {
            chip(
                ElementId::NamedInteger("search-room".into(), index as u64),
                name,
                true,
                Tone::Accent,
                theme,
            )
            .max_w(px(220.))
            .truncate()
            .child(icon(Icon::Cross, px(12.)))
            .on_click(cx.listener(move |this, _, _, cx| this.remove_room(&id, cx)))
        });
        h_flex()
            .flex_wrap()
            .gap(px(8.))
            .child(
                chip(
                    "search-base",
                    base,
                    !global && none_picked,
                    Tone::Accent,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.change_scope(false, cx))),
            )
            .child(
                chip(
                    "search-global",
                    diddy_i18n::t!("Global"),
                    global && none_picked,
                    Tone::Accent,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.change_scope(true, cx))),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(20.))
                    .flex_none()
                    .bg(theme.foreground.opacity(0.15)),
            )
            .children(room_chips)
            .child(
                pill("search-select-rooms", theme)
                    .child(icon(Icon::PlusCircle, px(14.)))
                    .child(diddy_i18n::t!("Select Rooms"))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.open_picker(event.position(), window, cx)
                    })),
            )
            .child(div().flex_1())
            .children(sortable.then(|| {
                pill("search-order", theme)
                    .child(icon(Icon::Sort, px(12.)))
                    .child(order_label(order))
                    .child(icon(Icon::ChevronBottom, px(12.)))
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        this.menu = Some((FilterMenu::Order, event.position()));
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    fn render_group(
        &self,
        index: usize,
        room_id: &str,
        hits: &[SearchHit],
        marks: &[&str],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let legacy = settings::store(cx)
            .read(cx)
            .settings()
            .legacy_username_color;
        let senders = self.senders.get(room_id);
        let state = self.state.read(cx);
        let room = state.rooms.iter().find(|room| room.id == room_id);
        let name = room.map_or(room_id, RoomSummary::title);
        let mark = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.28)),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let rows: Vec<AnyElement> = hits
            .iter()
            .enumerate()
            .map(|(row, hit)| {
                let ranges = match_ranges(&hit.snippet, marks.iter().copied());
                let text = StyledText::new(hit.snippet.clone())
                    .with_highlights(ranges.into_iter().map(|range| (range, mark)));
                let tag = senders.map(|senders| senders.tag_of(&hit.sender_id));
                let color = sender_color(
                    &hit.sender_id,
                    state.profile(&hit.sender_id),
                    tag.as_ref().and_then(|tag| tag.color.as_deref()),
                    legacy,
                    theme,
                )
                .unwrap_or(theme.foreground);
                let room_id = hit.room_id.clone();
                let event_id = hit.event_id.clone();
                let jump = h_flex()
                    .flex_none()
                    .gap(px(4.))
                    .invisible()
                    .group_hover("search-hit", |el| el.visible())
                    .text_size(fs(font_size::CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!("Jump"))
                    .child(icon(Icon::ArrowRight, px(14.)));
                list_row(
                    ElementId::NamedInteger("search-hit".into(), (index * 1000 + row) as u64),
                    theme,
                )
                .group("search-hit")
                .items_start()
                .child(
                    Avatar::new(hit.sender_name.clone())
                        .seed(hit.sender_id.clone())
                        .place(crate::avatar_motion_model::AvatarPlace::Chat)
                        .image(
                            state
                                .profile(&hit.sender_id)
                                .and_then(|profile| profile.avatar_url.clone()),
                        )
                        .size(px(32.)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(fs(font_size::BODY))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color)
                                        .child(hit.sender_name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(fs(font_size::CAPTION))
                                        .text_color(theme.muted_foreground)
                                        .child(local_header_time_label(hit.timestamp_ms)),
                                )
                                .children(trust_mark::sign(
                                    ElementId::NamedInteger(
                                        "search-hit-trust".into(),
                                        (index * 1000 + row) as u64,
                                    ),
                                    hit.trust,
                                    theme,
                                ))
                                .child(div().flex_1())
                                .child(jump),
                        )
                        .child(
                            div()
                                .text_size(fs(font_size::BODY))
                                .line_height(fs(19.))
                                .child(text),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_hit(room_id.clone(), event_id.clone(), cx)
                }))
                .into_any_element()
            })
            .collect();
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(room_avatar(room, name, room_id, 20., theme))
                    .child(section_title(name.to_owned())),
            )
            .child(list_card(theme).children(rows))
            .into_any_element()
    }

    /// A search that found nothing, or could not look anywhere.
    fn render_nothing(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        if rooms_to_search(&self.filter, &state.rooms, &state.spaces).is_none() {
            return EmptyState::new(Icon::Search, diddy_i18n::text(NO_ROOMS_TEXT).to_owned())
                .compact()
                .action(
                    Button::new("search-pick-rooms", diddy_i18n::t!("Select Rooms"))
                        .primary()
                        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                            this.open_picker(event.position(), window, cx)
                        })),
                )
                .into_any_element();
        }
        let narrowed = !self.filter.global || !self.filter.rooms.is_empty();
        let empty = EmptyState::new(Icon::Search, no_results_text(self.list.term())).compact();
        if narrowed {
            empty.action(
                Button::new("search-everywhere", diddy_i18n::t!("Search all rooms"))
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| this.change_scope(true, cx))),
            )
        } else {
            empty
        }
        .into_any_element()
    }

    /// Under a private search: how far back it has looked, what it could not read, and the
    /// way to look further.
    fn render_history(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.list.private() {
            return None;
        }
        let more = *self.list.status() == SearchStatus::More;
        // Also between the rounds of a search that reads on.
        let searched_to = self
            .list
            .searched_to_ms()
            .filter(|_| more || *self.list.status() == SearchStatus::Loading)
            .map(|sent| searched_back_to(&local_date_label(sent)));
        let count = self.list.unreadable();
        let unreadable = (count > 0).then(|| undecrypted_text(count));
        if !more && searched_to.is_none() && unreadable.is_none() {
            return None;
        }
        let older = more.then(|| {
            Button::new("search-older", diddy_i18n::t!("Search older messages"))
                .secondary()
                .on_click(cx.listener(|this, _, _, cx| this.load_more(cx)))
        });
        Some(
            v_flex()
                .items_center()
                .gap(px(8.))
                .text_center()
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .children(searched_to)
                .children(unreadable)
                .children(older)
                .into_any_element(),
        )
    }

    /// While results are on their way: how far a private search got, and placeholders.
    fn render_loading(&self, rows: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap(px(12.))
            .children(self.render_history(theme, cx))
            .child(skeleton_rows(rows, theme))
            .into_any_element()
    }

    fn render_results(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let term = self.list.term().to_owned();
        let show_retry = retry_matches(self.term.read(cx).value(), &self.list);
        let retry = |cx: &mut Context<Self>| {
            Button::new("search-retry", diddy_i18n::t!("Retry"))
                .secondary()
                .on_click(cx.listener(|this, _, _, cx| this.retry(cx)))
        };
        if self.list.hits().is_empty() {
            match self.list.status() {
                SearchStatus::Idle if theme.cell.is_some() => return div().into_any_element(),
                SearchStatus::Idle => {
                    return EmptyState::new(Icon::Search, diddy_i18n::t!("Search Messages"))
                        .text(diddy_i18n::t!("Type a keyword to find messages."))
                        .compact()
                        .into_any_element();
                }
                SearchStatus::End => {
                    return v_flex()
                        .gap(px(12.))
                        .child(self.render_nothing(cx))
                        .children(self.render_history(theme, cx))
                        .into_any_element();
                }
                SearchStatus::Loading => return self.render_loading(5, theme, cx),
                SearchStatus::More => {
                    return self
                        .render_history(theme, cx)
                        .unwrap_or_else(|| skeleton_rows(5, theme).into_any_element());
                }
                SearchStatus::Failed(error) => {
                    let title = diddy_i18n::t!("Search failed");
                    return if show_retry {
                        error_state(title, error.clone(), retry(cx))
                    } else {
                        EmptyState::new(Icon::Warning, title)
                            .text(error.clone())
                            .into_any_element()
                    };
                }
            }
        }
        let hits = self.list.hits();
        let marks = self.list.marks();
        let groups: Vec<AnyElement> = self
            .list
            .groups()
            .into_iter()
            .enumerate()
            .map(|(index, group)| {
                self.render_group(index, &group.room_id, &hits[group.hits], &marks, theme, cx)
            })
            .collect();
        let end: Option<AnyElement> = match self.list.status() {
            // More results load as the end of the list comes near, but in a private search
            // only a few rounds per click.
            SearchStatus::Loading => Some(self.render_loading(2, theme, cx)),
            SearchStatus::More => Some(
                self.render_history(theme, cx)
                    .unwrap_or_else(|| skeleton_rows(2, theme).into_any_element()),
            ),
            SearchStatus::Failed(error) => Some(
                note(Tone::Critical, theme)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Search failed")),
                    )
                    .child(error.clone())
                    .when(show_retry, |note| note.child(h_flex().child(retry(cx))))
                    .into_any_element(),
            ),
            SearchStatus::End => self.render_history(theme, cx),
            SearchStatus::Idle => None,
        };
        v_flex()
            .gap(px(20.))
            .child(
                div()
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(results_title(&term)),
            )
            .children(groups)
            .children(end)
            .into_any_element()
    }

    fn render_filter_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (kind, position) = self.menu?;
        let view = cx.weak_entity();
        let menu = ContextMenu::new(position, move |_, cx| {
            view.update(cx, |this, cx| {
                this.menu = None;
                cx.notify();
            })
            .ok();
        });
        let mut menu = menu;
        if kind == FilterMenu::Scope {
            let state = self.state.read(cx);
            let base = base_label(&self.filter.base, &state.spaces).to_owned();
            let picked = self
                .filter
                .rooms
                .iter()
                .any(|id| state.rooms.iter().any(|room| room.id == *id));
            for (global, label) in [(false, base), (true, diddy_i18n::t!("Global").to_owned())] {
                menu = menu
                    .item(
                        label,
                        None,
                        false,
                        cx.listener(move |this, _, _, cx| this.change_scope(global, cx)),
                    )
                    .checked(!picked && self.filter.global == global);
            }
            return Some(
                menu.separator()
                    .item_with_icon(
                        diddy_i18n::t!("Select Rooms"),
                        Icon::Filter,
                        cx.listener(move |this, _, window, cx| {
                            this.open_picker(position, window, cx)
                        }),
                    )
                    .checked(picked),
            );
        }
        for order in [SearchOrder::Recent, SearchOrder::Relevance] {
            let view = cx.weak_entity();
            menu = menu
                .item(
                    sort_title(order, crate::state::on_phone(cx)),
                    None,
                    false,
                    move |_, _, cx| {
                        view.update(cx, |this, cx| this.set_order(order, cx)).ok();
                    },
                )
                .checked(order == self.filter.order);
        }
        Some(menu)
    }

    /// Finds the rooms of the popover again if its filter text, the search
    /// filter or the rooms changed.
    fn update_choices(&mut self, cx: &App) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let state = self.state.read(cx);
        let wanted = folded(picker.filter.read(cx).value().trim());
        let revision = state.rooms_spaces_revision;
        let of = picker.choices.of.as_ref();
        if of.is_some_and(|(text, filter, rooms)| {
            *text == wanted && *filter == self.filter && *rooms == revision
        }) {
            return;
        }
        // Another text starts at the top.
        if of.is_some_and(|(text, ..)| *text != wanted) {
            picker.scroll.set_offset(Point::default());
        }
        picker.choices.rows = picker_rows(&self.filter, &state.rooms, &state.spaces, &wanted);
        picker.choices.of = Some((wanted, self.filter.clone(), revision));
    }

    fn render_pick(
        &self,
        index: usize,
        row_height: Pixels,
        room: &RoomSummary,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let selected = self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.selected.contains(&room.id));
        let id = room.id.clone();
        list_row(
            ElementId::NamedInteger("search-pick".into(), index as u64),
            theme,
        )
        .flex_none()
        .h(row_height)
        .py(px(0.))
        .gap(px(8.))
        .when(selected, |el| {
            let (fill, text) = Tone::Accent.colors(theme);
            el.bg(fill).text_color(text)
        })
        .child(room_avatar(Some(room), room.title(), &room.id, 24., theme))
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
    }

    fn render_picker(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let wanted = picker
            .choices
            .of
            .as_ref()
            .map_or_else(String::new, |(wanted, ..)| wanted.clone());
        let found = picker.choices.rows.len();
        let phone = theme.cell.is_some();
        let row_height =
            fs(PICK_ROW)
                .to_pixels(window.rem_size())
                .max(px(if phone { 50. } else { 24. }));
        let rows = (found > 0).then(|| {
            let theme = theme.clone();
            virtual_rows(
                found,
                row_height,
                px(2.),
                &picker.scroll,
                cx,
                move |this, range, _, cx| {
                    range
                        .map(|row| {
                            let room = this.picker.as_ref().and_then(|picker| {
                                let index = *picker.choices.rows.get(row)?;
                                this.state.read(cx).rooms.get(index)
                            });
                            match room {
                                Some(room) => this.render_pick(row, row_height, room, &theme, cx),
                                None => div().into_any_element(),
                            }
                        })
                        .collect()
                },
            )
        });
        let count = picker.selected.len();
        let title = if wanted.is_empty() {
            diddy_i18n::t!("Rooms").to_owned()
        } else {
            diddy_i18n::t!("Rooms for \"{{wanted}}\"", wanted = wanted)
        };
        let body = v_flex()
            .id("search-picker")
            .occlude()
            .gap(px(8.))
            .text_color(theme.foreground)
            .text_size(fs(font_size::BODY))
            .map(|el| {
                if phone {
                    return el.min_h_0().px(px(16.));
                }
                el.w(px(300.))
                    .max_h(px(420.))
                    .p(px(8.))
                    .rounded(radius::ROW)
                    .border_1()
                    .border_color(theme.rim)
                    .bg(theme.popover)
                    .shadow(theme.shadow_3())
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.picker = None;
                        cx.notify();
                    }))
            })
            .child(search_field(&picker.filter, None, theme))
            .child(field_label(title, theme))
            .child(
                v_flex()
                    .id("search-picker-rooms")
                    .flex_1()
                    .min_h(px(0.))
                    .max_h(px(if phone { 420. } else { 240. }))
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll)
                    .children(rows)
                    .when(found == 0, |el| {
                        el.child(
                            div()
                                .p(px(16.))
                                .text_center()
                                .text_color(theme.muted_foreground)
                                .child(diddy_i18n::t!("No matching rooms. Try a shorter name.")),
                        )
                    }),
            )
            .child(
                h_flex()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.))
                    .flex_row_reverse()
                    .child(
                        Button::new(
                            "search-picker-save",
                            if count > 0 {
                                diddy_i18n::t!("Save ({{count}})", count = count).to_owned()
                            } else {
                                diddy_i18n::t!("Save").to_owned()
                            },
                        )
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.save_picker(cx))),
                    )
                    .child(
                        Button::new("search-picker-clear", diddy_i18n::t!("Deselect All"))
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
        if phone {
            let this = cx.weak_entity();
            return Some(
                PopoverSheet::new("search-picker-sheet", body, move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.picker = None;
                        cx.notify();
                    })
                    .ok();
                })
                .into_any_element(),
            );
        }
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

impl Render for MessageSearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let theme = cx.theme().clone();
        // Near the end of the results the next page is asked for.
        let status = self.list.status();
        let paging = Paging {
            has_more: self.list.loads_on_scroll(),
            loading: status == &SearchStatus::Loading,
            failed: matches!(status, SearchStatus::Failed(_)),
        };
        let remaining = remaining_below(
            f32::from(self.scroll.offset().y),
            f32::from(self.scroll.max_offset().y),
        );
        if should_load_more(remaining, paging) {
            cx.defer_in(window, |this, _, cx| this.load_more(cx));
        }
        self.update_choices(cx);
        let note = if self.private_search(cx) {
            PRIVATE_NOTE
        } else {
            ENCRYPTED_NOTE
        };
        let header = page_header(Icon::Search, diddy_i18n::t!("Message Search"), None, cx);
        let column = page_column()
            .gap(px(20.))
            .child(
                v_flex()
                    .gap(px(if theme.cell.is_some() { 5. } else { 12. }))
                    .child(self.render_search_field(&theme, cx))
                    .child(self.render_filters(&theme, cx))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(icon(Icon::Lock, px(12.)))
                            .child(div().flex_1().min_w_0().child(diddy_i18n::text(note))),
                    ),
            )
            .child(self.render_results(&theme, cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(bounce(
                "message-search-body-ends",
                self.scroll.clone(),
                page_body("message-search-body")
                    .track_scroll(&self.scroll)
                    .child(column),
            ))
            .children(self.render_filter_menu(cx))
            .children(self.render_picker(&theme, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_a_failed_search_blocks_retry_until_the_term_is_restored() {
        let mut list = SearchList::default();
        let first = list
            .search("alpha", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        list.apply(first.generation, Err("offline".into()));
        assert!(!retry_matches("beta", &list));
        assert_eq!(retry_request("beta", &mut list), None);
        assert_eq!(retry_request("", &mut list), None);
        assert_eq!(retry_request(" alpha ", &mut list), Some(first));
    }

    #[test]
    fn retry_keeps_the_failed_page_only_for_the_submitted_term() {
        let mut list = SearchList::default();
        let first = list
            .search("alpha", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        list.apply(
            first.generation,
            Ok(diddy_core::SearchResults {
                hits: vec![],
                highlights: vec![],
                next_batch: Some("page2".into()),
            }),
        );
        let next = list.load_more().unwrap();
        list.apply(next.generation, Err("offline".into()));
        assert_eq!(retry_request("beta", &mut list), None);
        assert_eq!(retry_request("alpha", &mut list), Some(next));
    }

    #[test]
    fn phone_scope_follows_the_rooms_being_searched() {
        let rooms = [
            ("!a".to_owned(), "Alpha".to_owned()),
            ("!b".to_owned(), "Beta".to_owned()),
        ];
        assert_eq!(scope_title("Work", false, &[]), "Work");
        assert_eq!(scope_title("Work", true, &[]), diddy_i18n::t!("Global"));
        for global in [true, false] {
            assert_eq!(scope_title("Work", global, &rooms[..1]), "Alpha");
            assert!(scope_title("Work", global, &rooms).contains('2'));
        }
    }
}
