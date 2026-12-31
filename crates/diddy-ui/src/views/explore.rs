//! Explore: the featured rooms and spaces and the public directory of a
//! server, as cards, with one search field for words and room addresses. The
//! rules are in [`crate::explore_model`].

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use diddy_core::{AskFirst, PublicRoom, RoomAddress};
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, Focusable, FontWeight, Pixels, Point, ScrollHandle,
    SharedString, Window, canvas, div, px,
};

use super::page_kit::{
    Tone, card, chip, error_state, page_body, page_column, page_header, pill, search_field,
    section_title,
};
use super::room_dialogs::RoomDialogs;
use crate::components::bounce::bounce;
use crate::components::focus;
use crate::components::{
    Avatar, Button, ContextMenu, EmptyState, IconButton, IconButtonSize, InputEvent, TextInput,
    h_flex, icon, kbd, skeleton, v_flex,
};
use crate::explore_model::{
    CARD_GAP, ExploreTarget, FEATURED_ROOMS, FEATURED_SPACES, Joins, PAGE_LIMITS, PageRequest,
    PageStatus, ROOM_TYPES, ServerPage, fallback_name, grid_columns, members_label,
    page_limit_label, results_title, room_type_label, typed_address,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::search_model::escape_clears;
use crate::state::{AppState, Page};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::waiting_room_model::Ticket;

/// A featured room or space: its preview once loaded.
enum Featured {
    Loading,
    Loaded(Box<PublicRoom>),
    Failed,
}

/// What a card shows.
struct CardData {
    /// Identifies the card for joining and its element ids.
    key: String,
    room_id: Option<String>,
    name: String,
    topic: String,
    /// The main address, shown below the topic.
    alias: Option<String>,
    avatar_url: Option<String>,
    member_count: Option<u64>,
    is_space: bool,
    address: RoomAddress,
}

impl CardData {
    fn from_room(room: &PublicRoom) -> Self {
        Self {
            key: room.room_id.clone(),
            room_id: Some(room.room_id.clone()),
            name: room.title().to_owned(),
            topic: room.topic.clone(),
            alias: room.alias.clone(),
            avatar_url: room.avatar_url.clone(),
            member_count: Some(room.member_count),
            is_space: room.is_space,
            address: room.address.clone(),
        }
    }

    /// A featured room, with what its address says while there is no preview.
    fn featured(address: &str, featured: Option<&Featured>, is_space: bool) -> Self {
        if let Some(Featured::Loaded(room)) = featured {
            let mut data = Self::from_room(room);
            data.key = address.to_owned();
            data.alias.get_or_insert_with(|| address.to_owned());
            return data;
        }
        let via = address
            .split_once(':')
            .map(|(_, server)| vec![server.to_owned()])
            .unwrap_or_default();
        Self {
            key: address.to_owned(),
            room_id: None,
            name: fallback_name(address),
            topic: String::new(),
            alias: Some(address.to_owned()),
            avatar_url: None,
            member_count: None,
            is_space,
            address: RoomAddress {
                target: address.to_owned(),
                via,
            },
        }
    }
}

pub struct ExploreView {
    state: Entity<AppState>,
    /// What the page shows now; follows [`AppState::explore`].
    target: ExploreTarget,
    term: Entity<TextInput>,
    page: ServerPage,
    featured: HashMap<String, Featured>,
    /// The joins under way, by [`CardData::key`].
    joins: Joins,
    /// The request behind the join whose room is to be shown, see [`AppState::ask_for_room`].
    shown_ticket: Option<Ticket>,
    join_errors: HashMap<String, String>,
    /// Shows the question to ask for an invite.
    dialogs: Entity<RoomDialogs>,
    /// Where the "Page Limit" menu is open.
    limit_menu: Option<Point<Pixels>>,
    scroll: ScrollHandle,
    /// The width of the card grid at the last paint.
    grid_width: Rc<Cell<f32>>,
    /// The text size setting, 1 at 100 %: larger text takes wider cards.
    text_scale: f32,
}

impl ExploreView {
    pub fn new(dialogs: Entity<RoomDialogs>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe_in(&state, window, |this, _, window, cx| {
            this.check_visit(cx);
            this.follow_target(window, cx);
            this.open_joined(cx);
            cx.notify();
        })
        .detach();
        let term = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search rooms or enter an address"))
                .bare(true)
        });
        // The clear button and the address card come and go with the text.
        cx.observe(&term, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &term,
            window,
            |this, term, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit(cx),
                InputEvent::PressEscape => {
                    let typed = term.read(cx).value();
                    if escape_clears(typed, &this.page.query().term) {
                        this.clear_search(window, cx);
                    } else {
                        this.state.update(cx, |state, cx| state.close_page(cx));
                    }
                }
                _ => {}
            },
        )
        .detach();
        let mut view = Self {
            state,
            target: ExploreTarget::Featured,
            term,
            page: ServerPage::default(),
            featured: HashMap::new(),
            joins: Joins::default(),
            shown_ticket: None,
            join_errors: HashMap::new(),
            dialogs,
            limit_menu: None,
            scroll: ScrollHandle::new(),
            grid_width: Rc::new(Cell::new(900.)),
            text_scale: 1.,
        };
        view.show(view.state.read(cx).explore.clone(), window, cx);
        view
    }

    fn follow_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.state.read(cx).explore.clone();
        if target != self.target {
            self.target = target.clone();
            self.joins.left();
            // What was typed belongs to the page left behind.
            self.term
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.start(target, cx);
        }
    }

    fn show(&mut self, target: ExploreTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.target = target.clone();
        if matches!(target, ExploreTarget::Server(_)) {
            focus::offer(&self.term.focus_handle(cx), window, cx);
        }
        self.start(target, cx);
    }

    fn start(&mut self, target: ExploreTarget, cx: &mut Context<Self>) {
        self.join_errors.clear();
        self.limit_menu = None;
        self.scroll.set_offset(Point::default());
        match target {
            ExploreTarget::Featured => self.load_featured(cx),
            ExploreTarget::Server(server) => {
                let request = self.page.open(&server);
                self.send(request, cx);
            }
        }
        cx.notify();
    }

    /// Asks for the previews of the featured rooms not loaded yet.
    fn load_featured(&mut self, cx: &mut Context<Self>) {
        for address in FEATURED_SPACES.iter().chain(FEATURED_ROOMS.iter()) {
            if matches!(
                self.featured.get(*address),
                Some(Featured::Loading | Featured::Loaded(_))
            ) {
                continue;
            }
            self.featured
                .insert((*address).to_owned(), Featured::Loading);
            let request = self
                .state
                .read(cx)
                .core()
                .room_preview((*address).to_owned());
            let address = (*address).to_owned();
            cx.spawn(async move |this, cx| {
                let result = request.await;
                this.update(cx, |this, cx| {
                    let featured = match result {
                        Ok(room) => Featured::Loaded(Box::new(room)),
                        Err(err) => {
                            tracing::warn!("loading the preview of {address} failed: {err:#}");
                            Featured::Failed
                        }
                    };
                    this.featured.insert(address, featured);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Enter: joins a typed address, else searches the words. On the featured
    /// page that searches the user's own server.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let term = self.term.read(cx).value().to_owned();
        if let Some(address) = typed_address(&term) {
            self.join(address.target.clone(), address, true, cx);
            return;
        }
        if term.trim().is_empty() {
            return;
        }
        if self.target == ExploreTarget::Featured {
            let Some(server) = self
                .state
                .read(cx)
                .own_user_id()
                .and_then(crate::profile_card_model::server_of)
                .map(str::to_owned)
            else {
                return;
            };
            let target = ExploreTarget::Server(server.clone());
            // Set first, so the page does not load twice.
            self.target = target.clone();
            self.joins.left();
            self.state
                .update(cx, |state, cx| state.open_explore(target, cx));
            self.page.open(&server);
        }
        if let Some(request) = self.page.search(&term) {
            self.send(request, cx);
        }
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.term
            .update(cx, |input, cx| input.set_value("", window, cx));
        if self.target != ExploreTarget::Featured && !self.page.query().term.is_empty() {
            let request = self.page.clear_search();
            self.send(request, cx);
        }
    }

    fn send(&mut self, request: PageRequest, cx: &mut Context<Self>) {
        self.scroll.set_offset(Point::default());
        let response = self.state.read(cx).core().public_rooms(request.query);
        let generation = request.generation;
        cx.spawn(async move |this, cx| {
            let result = response.await.map_err(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                if this.page.apply(generation, result) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Joins the room of `address`; with `open` it is shown once joined.
    fn join(&mut self, key: String, address: RoomAddress, open: bool, cx: &mut Context<Self>) {
        self.check_visit(cx);
        self.join_errors.remove(&key);
        cx.notify();
        if open {
            // Replaces the wait for a room asked for elsewhere, and the other way round.
            self.shown_ticket = Some(self.state.update(cx, |state, _| state.ask_for_room()));
        }
        if !self.joins.ask(&key, open, self.state.read(cx).moves()) {
            return;
        }
        let request = self.state.read(cx).core().join_room_at(address.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.check_visit(cx);
                let visit = this.state.read(cx).moves();
                match result {
                    Ok(room_id) => {
                        this.joins.answered(&key, Some(room_id), visit);
                    }
                    Err(err) => {
                        let prompt = this.joins.answered(&key, None, visit);
                        match err.downcast_ref::<AskFirst>() {
                            Some(ask) if prompt => this.dialogs.update(cx, |dialogs, cx| {
                                dialogs.open_ask(address, None, ask.asked, window, cx)
                            }),
                            Some(_) => {}
                            None => {
                                this.join_errors.insert(key, format!("{err:#}"));
                            }
                        }
                    }
                }
                this.open_joined(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // A reply can arrive before the state observer handles navigation.
    fn check_visit(&mut self, cx: &Context<Self>) {
        let state = self.state.read(cx);
        if state.page != Some(Page::Explore)
            || state.explore != self.target
            || self
                .shown_ticket
                .is_some_and(|ticket| !state.is_still_asked(ticket))
        {
            self.shown_ticket = None;
            self.joins.left();
        }
    }

    /// Shows the room that was waited for, once the room list has it.
    fn open_joined(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if let Some(room_id) = self.joins.take_ready(|id| state.is_joined(id)) {
            self.state
                .update(cx, |state, cx| state.reveal_room(room_id, cx));
        }
    }

    /// The button of a card or of the typed address: join, or go there once
    /// joined.
    fn join_button(
        &self,
        key: &str,
        joined: Option<String>,
        address: &RoomAddress,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let id = |what: &str| ElementId::Name(format!("{what}-{key}").into());
        if let Some(room_id) = joined {
            return Button::new(id("explore-open"), diddy_i18n::t!("Open"))
                .secondary()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let room_id = room_id.clone();
                    this.state
                        .update(cx, |state, cx| state.reveal_room(room_id, cx));
                }));
        }
        let joining = self.joins.running(key);
        let failed = self.join_errors.contains_key(key);
        let label = if joining {
            diddy_i18n::t!("Joining…")
        } else if failed {
            diddy_i18n::t!("Retry")
        } else {
            diddy_i18n::t!("Join")
        };
        let (key, address) = (key.to_owned(), address.clone());
        let button =
            Button::new(id("explore-join"), label)
                .loading(joining)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.join(key.clone(), address.clone(), open, cx)
                }));
        if failed {
            button.danger_soft()
        } else {
            button.soft()
        }
    }

    fn join_error(&self, key: &str, theme: &Theme) -> Option<gpui::Div> {
        let error = self.join_errors.get(key)?.clone();
        Some(
            div()
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.danger)
                .child(error),
        )
    }

    fn render_card(&self, data: CardData, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let joined = data
            .room_id
            .as_deref()
            .filter(|room_id| state.is_joined(room_id))
            .map(str::to_owned);
        let error = self.join_error(&data.key, theme);
        let button = self.join_button(&data.key, joined, &data.address, false, cx);
        let members = data.member_count.map(|count| {
            h_flex()
                .flex_none()
                .gap(px(4.))
                .child(icon(Icon::User, px(12.)))
                .child(members_label(count))
        });
        let space_badge = data.is_space.then(|| {
            div()
                .flex_none()
                .px(px(6.))
                .rounded_full()
                .bg(theme.foreground.opacity(0.08))
                .child(diddy_i18n::t!("Space"))
        });
        if theme.cell.is_some() {
            // A phone lists them as it lists chats: picture, who it is, and the way in.
            let meta = [
                data.member_count.map(members_label),
                data.is_space.then(|| diddy_i18n::t!("Space").to_owned()),
                data.alias.clone(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let detail = |text: String| {
                div()
                    .truncate()
                    .text_size(fs(13.))
                    .line_height(fs(18.))
                    .text_color(theme.muted_foreground)
                    .child(text)
            };
            return v_flex()
                .flex_1()
                .min_w_0()
                .py(px(4.))
                .gap(px(4.))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            Avatar::new(data.name.clone())
                                .seed(data.room_id.clone().unwrap_or_else(|| data.key.clone()))
                                .image(data.avatar_url.clone())
                                .size(px(48.)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(fs(16.))
                                        .line_height(fs(21.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(data.name.clone()),
                                )
                                .when(!meta.is_empty(), |el| el.child(detail(meta)))
                                .when(!data.topic.is_empty(), |el| {
                                    el.child(detail(data.topic.clone()))
                                }),
                        )
                        .child(button),
                )
                .children(error)
                .into_any_element();
        }
        let line = font_size::CAPTION * 1.45;
        card(theme)
            .flex_1()
            .min_w_0()
            .p(px(16.))
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(12.))
                    .child(
                        Avatar::new(data.name.clone())
                            .seed(data.room_id.clone().unwrap_or_else(|| data.key.clone()))
                            .image(data.avatar_url.clone())
                            .tinted()
                            .radius(radius::ROW)
                            .size(px(40.)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(section_title(data.name.clone()))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .h(fs(18.))
                                    .text_size(fs(font_size::CAPTION))
                                    .text_color(theme.muted_foreground)
                                    .children(members)
                                    .children(space_badge),
                            ),
                    ),
            )
            .child(
                // Grows, so the buttons of a row of cards line up.
                div()
                    .flex_grow_1()
                    .text_size(fs(font_size::CAPTION))
                    .line_height(fs(line))
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(data.topic.clone()),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CAPTION2))
                            .text_color(theme.muted_foreground)
                            .children(data.alias.clone()),
                    )
                    .child(button),
            )
            .children(error)
            .into_any_element()
    }

    /// A card that is still loading.
    fn render_card_skeleton(&self, theme: &Theme) -> AnyElement {
        card(theme)
            .flex_1()
            .min_w_0()
            .p(px(16.))
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(12.))
                    .child(skeleton(px(40.), px(40.), theme))
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(skeleton(px(110.), px(10.), theme))
                            .child(skeleton(px(70.), px(8.), theme)),
                    ),
            )
            .child(skeleton(px(180.), px(8.), theme))
            .child(skeleton(px(140.), px(8.), theme))
            .child(
                h_flex()
                    .justify_end()
                    .child(skeleton(px(64.), px(32.), theme)),
            )
            .into_any_element()
    }

    /// The typed address with a button to join it.
    fn render_address(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let address = typed_address(self.term.read(cx).value())?;
        let key = address.target.clone();
        let joined = self.state.read(cx).is_joined(&key).then(|| key.clone());
        let button = self.join_button(&key, joined, &address, true, cx);
        Some(
            card(theme)
                .p(px(12.))
                .gap(px(8.))
                .child(
                    h_flex()
                        .gap(px(12.))
                        .child(icon(Icon::Link, px(20.)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(font_size::BODY))
                                .font_weight(FontWeight::MEDIUM)
                                .child(key.clone()),
                        )
                        .child(button),
                )
                .children(self.join_error(&key, theme))
                .into_any_element(),
        )
    }

    /// The cards in rows of as many columns as the width takes.
    fn render_grid(&self, cards: Vec<AnyElement>) -> AnyElement {
        let columns = grid_columns(self.grid_width.get(), self.text_scale);
        let width = self.grid_width.clone();
        let mut cards = cards.into_iter();
        let mut rows = Vec::new();
        loop {
            let row: Vec<AnyElement> = cards.by_ref().take(columns).collect();
            if row.is_empty() {
                break;
            }
            let missing = columns - row.len();
            rows.push(
                h_flex()
                    .items_stretch()
                    .gap(px(CARD_GAP))
                    .children(row)
                    // Empty cells keep the last row's cards as wide as the others.
                    .children((0..missing).map(|_| div().flex_1().min_w_0()))
                    .into_any_element(),
            );
        }
        v_flex()
            .relative()
            .w_full()
            .gap(px(CARD_GAP))
            .child(
                canvas(
                    move |bounds, window, _| {
                        let new = f32::from(bounds.size.width);
                        if (width.get() - new).abs() > 0.5 {
                            width.set(new);
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(rows)
            .into_any_element()
    }

    fn render_featured(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let section = |this: &Self,
                       title: &'static str,
                       addresses: &[&str],
                       is_space: bool,
                       cx: &mut Context<Self>| {
            let cards: Vec<AnyElement> = addresses
                .iter()
                .map(|address| {
                    // Name and address are known before the preview is.
                    let data = CardData::featured(address, this.featured.get(*address), is_space);
                    this.render_card(data, theme, cx)
                })
                .collect();
            v_flex()
                .gap(px(12.))
                .child(section_title(title))
                .child(this.render_grid(cards))
        };
        v_flex()
            .gap(px(24.))
            .child(section(
                self,
                diddy_i18n::t!("Featured Spaces"),
                &FEATURED_SPACES,
                true,
                cx,
            ))
            .child(section(
                self,
                diddy_i18n::t!("Featured Rooms"),
                &FEATURED_ROOMS,
                false,
                cx,
            ))
            .into_any_element()
    }

    fn render_search_field(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let searched = self.target != ExploreTarget::Featured && !self.page.query().term.is_empty();
        let trailing = if searched || !self.term.read(cx).value().is_empty() {
            IconButton::new("explore-search-clear", Icon::Cross, diddy_i18n::t!("Clear"))
                .size(if theme.cell.is_some() {
                    IconButtonSize::Medium
                } else {
                    IconButtonSize::Small
                })
                .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
                .into_any_element()
        } else {
            kbd("Enter", theme).into_any_element()
        };
        search_field(&self.term, Some(trailing), theme).into_any_element()
    }

    fn render_filters(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let current = self.page.query().room_type;
        let limit = pill("explore-limit", theme)
            .child(page_limit_label(self.page.query().limit))
            .child(icon(Icon::ChevronBottom, px(12.)))
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                this.limit_menu = Some(event.position());
                cx.notify();
            }));
        if theme.cell.is_some() {
            let selected = ROOM_TYPES
                .iter()
                .position(|t| *t == current)
                .unwrap_or_default();
            let this = cx.weak_entity();
            let types = super::settings::kit::segmented(
                "explore-types",
                &ROOM_TYPES.map(room_type_label),
                selected,
                move |index, _, cx| {
                    this.update(cx, |this, cx| {
                        let request = this.page.set_room_type(ROOM_TYPES[index]);
                        this.send(request, cx);
                    })
                    .ok();
                },
            );
            return v_flex()
                .gap(px(8.))
                .child(types)
                .child(h_flex().justify_end().child(limit))
                .into_any_element();
        }
        let chips = ROOM_TYPES.map(|room_type| {
            chip(
                ElementId::Name(format!("explore-type-{}", room_type_label(room_type)).into()),
                room_type_label(room_type),
                room_type == current,
                Tone::Accent,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let request = this.page.set_room_type(room_type);
                this.send(request, cx);
            }))
        });
        h_flex()
            .flex_wrap()
            .gap(px(8.))
            .children(chips)
            .child(div().flex_1())
            .child(limit)
            .into_any_element()
    }

    fn render_results(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let body: AnyElement = match self.page.status() {
            PageStatus::Loading => {
                self.render_grid((0..6).map(|_| self.render_card_skeleton(theme)).collect())
            }
            PageStatus::Failed(error) => error_state(
                diddy_i18n::t!("Could not load the public rooms"),
                error.clone(),
                Button::new("explore-retry", diddy_i18n::t!("Retry"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(request) = this.page.retry() {
                            this.send(request, cx);
                        }
                    })),
            ),
            PageStatus::Loaded if self.page.rooms().is_empty() => {
                let empty = EmptyState::new(Icon::Search, diddy_i18n::t!("No communities found!"));
                if self.page.query().term.is_empty() {
                    empty
                } else {
                    empty.action(
                        Button::new("explore-clear-empty", diddy_i18n::t!("Clear"))
                            .secondary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.clear_search(window, cx)),
                            ),
                    )
                }
                .into_any_element()
            }
            PageStatus::Loaded => {
                let cards: Vec<AnyElement> = self
                    .page
                    .rooms()
                    .iter()
                    .map(|room| self.render_card(CardData::from_room(room), theme, cx))
                    .collect();
                let paging = (self.page.has_prev() || self.page.has_next()).then(|| {
                    h_flex()
                        .gap(px(8.))
                        .justify_between()
                        .flex_wrap()
                        .child(
                            Button::new("explore-prev", diddy_i18n::t!("Previous Page"))
                                .secondary()
                                .disabled(!self.page.has_prev())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(request) = this.page.prev_page() {
                                        this.send(request, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new("explore-next", diddy_i18n::t!("Next Page"))
                                .secondary()
                                .disabled(!self.page.has_next())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(request) = this.page.next_page() {
                                        this.send(request, cx);
                                    }
                                })),
                        )
                });
                v_flex()
                    .gap(px(16.))
                    .child(self.render_grid(cards))
                    .children(paging)
                    .into_any_element()
            }
        };
        v_flex()
            .gap(px(12.))
            .child(section_title(results_title(&self.page.query().term)))
            .child(self.render_filters(theme, cx))
            .child(body)
            .into_any_element()
    }

    fn render_limit_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.limit_menu?;
        let view = cx.weak_entity();
        let mut menu = ContextMenu::new(position, move |_, cx| {
            view.update(cx, |this, cx| {
                this.limit_menu = None;
                cx.notify();
            })
            .ok();
        });
        for limit in PAGE_LIMITS {
            let view = cx.weak_entity();
            menu = menu
                .item(limit.to_string(), None, false, move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.limit_menu = None;
                        let request = this.page.set_limit(limit);
                        this.send(request, cx);
                    })
                    .ok();
                })
                .checked(limit == self.page.query().limit);
        }
        Some(menu)
    }
}

impl Render for ExploreView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        self.text_scale = f32::from(window.rem_size()) / 16.;
        let theme = cx.theme().clone();
        let (header, body) = match self.target.clone() {
            ExploreTarget::Featured => (
                page_header(Icon::Bulb, diddy_i18n::t!("Featured"), None, cx),
                self.render_featured(&theme, cx),
            ),
            ExploreTarget::Server(server) => (
                page_header(Icon::Server, SharedString::from(server), None, cx),
                self.render_results(&theme, cx),
            ),
        };
        let column = page_column()
            .gap(px(20.))
            .child(self.render_search_field(&theme, cx))
            .children(self.render_address(&theme, cx))
            .child(body);
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(bounce(
                "explore-body-ends",
                self.scroll.clone(),
                page_body("explore-body")
                    .track_scroll(&self.scroll)
                    .child(column),
            ))
            .children(self.render_limit_menu(cx))
    }
}
