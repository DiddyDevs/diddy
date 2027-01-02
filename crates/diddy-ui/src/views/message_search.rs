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
    AnyElement, App, ClickEvent, ElementId, Entity, FocusHandle, Focusable, FontWeight, Global,
    HighlightStyle, ListAlignment, ListOffset, ListState, Pixels, Point, ScrollHandle, StyledText,
    Task, Window, anchored, canvas, deferred, div, list, px,
};

use super::page_kit::{
    Tone, chip, error_state, field_label, list_card_slice, list_row, note, page_column, page_foot,
    page_header, pill, room_avatar, search_field, section_title, skeleton_rows,
};
use super::trust_mark;
use crate::components::bounce::{Scrolls, bounce, list_room};
use crate::components::sheet::PopoverSheet;
use crate::components::{
    Avatar, Button, ContextMenu, EmptyState, IconButton, IconButtonSize, InputEvent, TextInput,
    focus, h_flex, icon, kbd, v_flex, virtual_rows,
};
use crate::icons::Icon;
use crate::load_more_model::{LOAD_WITHIN, Paging, should_load_more};
use crate::name_search::folded;
use crate::native::FieldKind;
use crate::search_model::{
    ENCRYPTED_NOTE, Handoff, ListEnd, NO_ROOMS_TEXT, PRIVATE_NOTE, SearchFilter, SearchList,
    SearchRequest, SearchRow, SearchScope, SearchStatus, base_label, escape_clears, is_private,
    list_end, match_ranges, no_results_text, order_label, picker_rows, place_of, results_title,
    rooms_to_search, search_rows, searched_back_to, undecrypted_text,
};
use crate::sender_model::sender_color;
use crate::settings;
use crate::space_model::changed_rows;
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

/// How far outside the view the rows are measured ahead. More than where the next page loads: the
/// end of the results is known by the time it comes that near.
const OVERDRAW: f32 = 600.;
const _: () = assert!(OVERDRAW > LOAD_WITHIN);

/// What stays in view around the result the keyboard is on: a piece of the next one, behind the
/// header of a room if need be, as Tab only reaches what is built.
const AROUND_FOCUS: f32 = 72.;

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
    /// Looks through the messages stored on this device for it, beside the requests.
    stored: Option<Task<()>>,
    /// What its rounds hand on to the next, also after a click on "Search older messages".
    trail: HistoryTrail,
    /// The whole page below its header, with a row for each of `rows`.
    results: ListState,
    rows: Vec<SearchRow>,
    /// The revision of the hits and the end that `rows` are for.
    rows_of: Option<(u64, Option<ListEnd>)>,
    /// The root font size the rows were measured with.
    rem: Pixels,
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

/// Inside the result with `focus`: scrolls it into view while the keyboard is on it.
fn reveal_focused(focus: &FocusHandle, window: &Window) -> Option<impl IntoElement + use<>> {
    (focus.is_focused(window) && window.last_input_was_keyboard()).then(|| {
        canvas(
            |bounds, window, _| {
                let around = fs(AROUND_FOCUS).to_pixels(window.rem_size());
                window.request_autoscroll(bounds.dilate(around));
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    })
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
        let focus = term.focus_handle(cx);
        focus.focus(window, cx);
        let results = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        // Typing goes on while the field is scrolled out of view.
        results.splice_focusable(0..0, [Some(focus)]);
        let mut view = Self {
            timeline,
            state,
            scope,
            term,
            filter,
            list: SearchList::default(),
            history: None,
            stored: None,
            trail: HistoryTrail::default(),
            results,
            rows: vec![SearchRow::Controls],
            rows_of: None,
            rem: window.rem_size(),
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
        self.results.scroll_to(ListOffset::default());
        match request {
            Some(request) => self.send(request, cx),
            None => {
                self.stop_history();
                cx.notify();
            }
        }
    }

    /// Nobody waits for the private search any more.
    fn stop_history(&mut self) {
        self.history = None;
        self.stored = None;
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
            self.results.scroll_to(ListOffset::default());
            self.send(request, cx);
        } else {
            self.stop_history();
            cx.notify();
        }
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.term
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.list.search("", None, self.filter.order, &[]);
        self.stop_history();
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
        self.stop_history();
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
    /// way. What the loaded messages have shows at once, then what the stored ones have, both
    /// while the older ones are fetched, and then what each round of them has.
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
            self.search_stored(generation, room.clone(), query.term.clone(), cx);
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

    /// Lists what the messages stored on this device have for the private search `generation`.
    fn search_stored(
        &mut self,
        generation: u64,
        room: String,
        term: String,
        cx: &mut Context<Self>,
    ) {
        let core = self.state.read(cx).core();
        let stored = core.search_stored_history(room, term);
        self.stored = Some(cx.spawn(async move |this, cx| match stored.await {
            Ok(hits) => {
                this.update(cx, |this, cx| {
                    if this.list.preview(generation, hits) {
                        this.load_senders(cx);
                        cx.notify();
                    }
                })
                .ok();
            }
            // The rounds find the same.
            Err(err) => tracing::warn!("searching the stored messages failed: {err:#}"),
        }));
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

    /// The top of the page: the search field, the filters and who gets to see the term.
    fn render_controls(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let note = if self.private_search(cx) {
            PRIVATE_NOTE
        } else {
            ENCRYPTED_NOTE
        };
        v_flex()
            .pt(px(16.))
            .gap(px(if theme.cell.is_some() { 5. } else { 12. }))
            .child(self.render_search_field(theme, cx))
            .child(self.render_filters(theme, cx))
            .child(
                h_flex()
                    .gap(px(6.))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(icon(Icon::Lock, px(12.)))
                    .child(div().flex_1().min_w_0().child(diddy_i18n::text(note))),
            )
            .into_any_element()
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

    /// Brings `rows` up to date, and tells the list which of them changed.
    fn sync_rows(&mut self) {
        let of = (self.list.revision(), list_end(&self.list));
        if self.rows_of == Some(of) {
            return;
        }
        self.rows_of = Some(of);
        let rows = search_rows(&self.list);
        let keys = |rows: &[SearchRow]| rows.iter().map(SearchRow::key).collect::<Vec<_>>();
        if let Some((range, count)) = changed_rows(&keys(&self.rows), &keys(&rows)) {
            let top = self.results.logical_scroll_top();
            self.results.splice(range, count);
            if let Some(item_ix) = place_of(&self.rows, top.item_ix, &rows) {
                self.results.scroll_to(ListOffset { item_ix, ..top });
            }
        }
        self.rows = rows;
    }

    fn render_row(
        &self,
        index: usize,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.rows.get(index) else {
            return div().into_any_element();
        };
        let content = match row {
            SearchRow::Controls => self.render_controls(theme, cx),
            SearchRow::NoHits => div()
                .pt(px(20.))
                .child(self.render_no_hits(theme, cx))
                .into_any_element(),
            SearchRow::Title => div()
                .pt(px(20.))
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(results_title(self.list.term()))
                .into_any_element(),
            SearchRow::Room { hit, .. } => match self.list.hits().get(*hit) {
                Some(hit) => self.render_room(&hit.room_id, theme, cx),
                None => div().into_any_element(),
            },
            SearchRow::Hit {
                hit, top, bottom, ..
            } => match self.list.hits().get(*hit) {
                Some(hit) => list_card_slice(theme, *top, *bottom)
                    .child(self.render_hit(hit, theme, window, cx))
                    .into_any_element(),
                None => div().into_any_element(),
            },
            SearchRow::End(end) => div()
                .pt(px(20.))
                .child(self.render_end(*end, theme, cx))
                .into_any_element(),
            // Not padding of the list: that shows the search field again, which the list keeps
            // under its last row while it has the focus and is out of view.
            SearchRow::Foot => div().h(page_foot()).into_any_element(),
        };
        div()
            .w_full()
            .px(px(16.))
            .child(page_column().child(content))
            .into_any_element()
    }

    /// The room above its results.
    fn render_room(&self, room_id: &str, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let room = state.rooms.iter().find(|room| room.id == room_id);
        let name = room.map_or(room_id, RoomSummary::title);
        h_flex()
            .pt(px(20.))
            .pb(px(8.))
            .gap(px(8.))
            .child(room_avatar(room, name, room_id, 20., theme))
            .child(section_title(name.to_owned()))
            .into_any_element()
    }

    fn render_hit(
        &self,
        hit: &SearchHit,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = |name: &str| ElementId::Name(format!("{name}-{}", hit.event_id).into());
        let focus = window
            .use_keyed_state(id("search-hit-focus"), cx, |_, cx| {
                cx.focus_handle().tab_index(0).tab_stop(true)
            })
            .read(cx)
            .clone();
        let legacy = settings::store(cx)
            .read(cx)
            .settings()
            .legacy_username_color;
        let state = self.state.read(cx);
        let mark = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.28)),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let ranges = match_ranges(&hit.snippet, self.list.marks());
        let text = StyledText::new(hit.snippet.clone())
            .with_highlights(ranges.into_iter().map(|range| (range, mark)));
        let tag = self
            .senders
            .get(&hit.room_id)
            .map(|senders| senders.tag_of(&hit.sender_id));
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
        let ring = focus::inner_ring(theme);
        list_row(id("search-hit"), theme)
            .track_focus(&focus)
            .focus_visible(move |el| el.shadow(ring))
            .group("search-hit")
            .relative()
            .items_start()
            .children(reveal_focused(&focus, window))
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
                            .children(trust_mark::sign(id("search-hit-trust"), hit.trust, theme))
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

    /// Asks again for what failed, unless the field has another term by now.
    fn render_retry(&self, cx: &mut Context<Self>) -> Option<Button> {
        retry_matches(self.term.read(cx).value(), &self.list).then(|| {
            Button::new("search-retry", diddy_i18n::t!("Retry"))
                .secondary()
                .on_click(cx.listener(|this, _, _, cx| this.retry(cx)))
        })
    }

    /// In place of results while there are none.
    fn render_no_hits(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        match self.list.status() {
            SearchStatus::Idle if theme.cell.is_some() => div().into_any_element(),
            SearchStatus::Idle => EmptyState::new(Icon::Search, diddy_i18n::t!("Search Messages"))
                .text(diddy_i18n::t!("Type a keyword to find messages."))
                .compact()
                .into_any_element(),
            SearchStatus::End => v_flex()
                .gap(px(12.))
                .child(self.render_nothing(cx))
                .children(self.render_history(theme, cx))
                .into_any_element(),
            SearchStatus::Loading => self.render_loading(5, theme, cx),
            SearchStatus::More => self
                .render_history(theme, cx)
                .unwrap_or_else(|| skeleton_rows(5, theme).into_any_element()),
            SearchStatus::Failed(error) => {
                let title = diddy_i18n::t!("Search failed");
                match self.render_retry(cx) {
                    Some(retry) => error_state(title, error.clone(), retry),
                    None => EmptyState::new(Icon::Warning, title)
                        .text(error.clone())
                        .into_any_element(),
                }
            }
        }
    }

    /// Under the results. More of them load as this comes near, but in a private search only a
    /// few rounds per click.
    fn render_end(&self, end: ListEnd, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        match (end, self.list.status()) {
            (ListEnd::Skeleton, _) => self.render_loading(2, theme, cx),
            (ListEnd::History, _) => div()
                .children(self.render_history(theme, cx))
                .into_any_element(),
            (ListEnd::Failed, SearchStatus::Failed(error)) => note(Tone::Critical, theme)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(diddy_i18n::t!("Search failed")),
                )
                .child(error.clone())
                .children(self.render_retry(cx).map(|retry| h_flex().child(retry)))
                .into_any_element(),
            (ListEnd::Failed, _) => div().into_any_element(),
        }
    }

    /// Asks for the next page near the end of the results. Goes after the list, which has
    /// measured its rows by then.
    fn load_near_end(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let status = self.list.status();
        let paging = Paging {
            has_more: self.list.loads_on_scroll(),
            loading: status == &SearchStatus::Loading,
            failed: matches!(status, SearchStatus::Failed(_)),
        };
        let results = self.results.clone();
        let view = cx.weak_entity();
        canvas(
            move |_, _, cx| {
                if should_load_more(list_room(&results, px(0.)).down, paging) {
                    cx.defer(move |cx| {
                        view.update(cx, |this, cx| this.load_more(cx)).ok();
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_0()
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
        let rem = window.rem_size();
        if std::mem::replace(&mut self.rem, rem) != rem {
            self.results.remeasure();
        }
        self.sync_rows();
        self.update_choices(cx);
        let header = page_header(Icon::Search, diddy_i18n::t!("Message Search"), None, cx);
        let rows = {
            let theme = theme.clone();
            list(
                self.results.clone(),
                cx.processor(move |this, index, window, cx| {
                    this.render_row(index, &theme, window, cx)
                }),
            )
            .flex_1()
            .w_full()
        };
        v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(bounce(
                "message-search-body-ends",
                Scrolls::list(self.results.clone(), px(0.)),
                rows,
            ))
            .child(self.load_near_end(cx))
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
