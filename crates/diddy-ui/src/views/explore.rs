use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use diddy_core::{PublicRoom, RoomAddress};
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, Focusable, FontWeight, Pixels, Point, ScrollHandle,
    SharedString, Window, canvas, div, px,
};

use super::page_kit::{
    Tone, card, chip, field_label, hero, note, page_body, page_column, page_header, pill,
    section_title,
};
use crate::components::{
    Avatar, Button, ContextMenu, InputEvent, Spinner, TextInput, h_flex, icon, v_flex,
};
use crate::explore_model::{
    ExploreTarget, FEATURED_ROOMS, FEATURED_SPACES, PAGE_LIMITS, PageRequest, PageStatus,
    ROOM_TYPES, ServerPage, fallback_name, grid_columns, members_label, page_limit_label,
    results_title, room_type_label,
};
use crate::icons::Icon;
use crate::search_model::escape_clears;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};

/// The space between cards, folds `config.space.S400`.
const GRID_GAP: f32 = 16.;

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
            topic: if room.topic.is_empty() {
                room.alias.clone().unwrap_or_else(|| room.room_id.clone())
            } else {
                room.topic.clone()
            },
            avatar_url: room.avatar_url.clone(),
            member_count: Some(room.member_count),
            is_space: room.is_space,
            address: room.address.clone(),
        }
    }

    fn featured(address: &str, featured: Option<&Featured>, is_space: bool) -> Self {
        if let Some(Featured::Loaded(room)) = featured {
            let mut data = Self::from_room(room);
            data.key = address.to_owned();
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
            topic: address.to_owned(),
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
    /// Cards being joined, by [`CardData::key`].
    joining: HashSet<String>,
    join_errors: HashMap<String, String>,
    /// Where the "Page Limit" menu is open.
    limit_menu: Option<Point<Pixels>>,
    scroll: ScrollHandle,
    /// The width of the card grid at the last paint.
    grid_width: Rc<Cell<f32>>,
}

impl ExploreView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, _, cx| {
            this.follow_target(cx);
            cx.notify();
        })
        .detach();
        let term = cx
            .new(|cx| TextInput::new(window, cx).placeholder(diddy_i18n::t!("Search for keyword")));
        cx.subscribe_in(
            &term,
            window,
            |this, term, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.search(cx),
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
            joining: HashSet::new(),
            join_errors: HashMap::new(),
            limit_menu: None,
            scroll: ScrollHandle::new(),
            grid_width: Rc::new(Cell::new(900.)),
        };
        view.show(view.state.read(cx).explore.clone(), window, cx);
        view
    }

    fn follow_target(&mut self, cx: &mut Context<Self>) {
        let target = self.state.read(cx).explore.clone();
        if target != self.target {
            self.target = target.clone();
            self.start(target, cx);
        }
    }

    fn show(&mut self, target: ExploreTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.target = target.clone();
        if matches!(target, ExploreTarget::Server(_)) {
            self.term.focus_handle(cx).focus(window, cx);
        }
        self.start(target, cx);
    }

    fn start(&mut self, target: ExploreTarget, cx: &mut Context<Self>) {
        self.join_errors.clear();
        self.limit_menu = None;
        self.scroll.scroll_to_item(0);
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

    fn search(&mut self, cx: &mut Context<Self>) {
        let term = self.term.read(cx).value().to_owned();
        if let Some(request) = self.page.search(&term) {
            self.send(request, cx);
        }
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.term
            .update(cx, |input, cx| input.set_value("", window, cx));
        let request = self.page.clear_search();
        self.send(request, cx);
    }

    fn send(&mut self, request: PageRequest, cx: &mut Context<Self>) {
        self.scroll.scroll_to_item(0);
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

    fn join(&mut self, key: String, address: RoomAddress, cx: &mut Context<Self>) {
        if !self.joining.insert(key.clone()) {
            return;
        }
        self.join_errors.remove(&key);
        let request = self.state.read(cx).core().join_room_at(address);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.joining.remove(&key);
                if let Err(err) = result {
                    this.join_errors.insert(key, format!("{err:#}"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_card(&self, data: CardData, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let joined = data
            .room_id
            .as_deref()
            .filter(|room_id| state.is_joined(room_id))
            .map(str::to_owned);
        let id = |what: &str| ElementId::Name(format!("{what}-{}", data.key).into());
        let error = self.join_errors.get(&data.key).cloned();
        let joining = self.joining.contains(&data.key);
        let button = match joined {
            Some(room_id) => Button::new(id("explore-view"), diddy_i18n::t!("View"))
                .secondary()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let room_id = room_id.clone();
                    this.state
                        .update(cx, |state, cx| state.reveal_room(room_id, cx));
                })),
            None => {
                let (key, address) = (data.key.clone(), data.address.clone());
                let label = if joining {
                    diddy_i18n::t!("Joining")
                } else if error.is_some() {
                    diddy_i18n::t!("Retry")
                } else {
                    diddy_i18n::t!("Join")
                };
                let button = Button::new(id("explore-join"), label)
                    .loading(joining)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.join(key.clone(), address.clone(), cx)
                    }));
                if error.is_some() {
                    button.danger()
                } else {
                    button.secondary()
                }
            }
        };
        let space_badge = data.is_space.then(|| {
            div()
                .px(px(6.))
                .py(px(2.))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(theme.secondary_line)
                .bg(theme.secondary)
                .text_size(px(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .child(diddy_i18n::t!("Space"))
        });
        let members = data.member_count.map(|count| {
            h_flex()
                .gap(px(4.))
                .text_size(px(font_size::CAPTION))
                .child(icon(Icon::User, px(12.)))
                .child(members_label(count))
        });
        // Three lines, also when shorter, so the cards of a row line up.
        let topic_height = px(font_size::CAPTION * 1.4 * 3.);
        card(theme)
            .flex_1()
            .min_w_0()
            .p(px(20.))
            .gap(px(12.))
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(
                        Avatar::new(data.name.clone())
                            .seed(data.room_id.clone().unwrap_or_else(|| data.key.clone()))
                            .image(data.avatar_url.clone())
                            .tinted()
                            .radius(radius::ROW)
                            .size(px(48.)),
                    )
                    .children(space_badge),
            )
            .child(
                v_flex()
                    .flex_1()
                    .gap(px(4.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(data.name.clone()),
                    )
                    .child(
                        div()
                            .min_h(topic_height)
                            .text_size(px(font_size::CAPTION))
                            .line_height(px(font_size::CAPTION * 1.4))
                            .line_clamp(3)
                            .child(data.topic.clone()),
                    ),
            )
            .children(members)
            .child(button)
            .children(error.map(|error| {
                div()
                    .text_size(px(font_size::CAPTION))
                    .text_color(theme.danger)
                    .child(error)
            }))
            .into_any_element()
    }

    /// The cards in rows of as many columns as the width takes.
    fn render_grid(&self, cards: Vec<AnyElement>) -> AnyElement {
        let columns = grid_columns(self.grid_width.get());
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
                    .gap(px(GRID_GAP))
                    .children(row)
                    // Empty cells keep the last row's cards as wide as the others.
                    .children((0..missing).map(|_| div().flex_1().min_w_0()))
                    .into_any_element(),
            );
        }
        v_flex()
            .relative()
            .w_full()
            .gap(px(GRID_GAP))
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
                    let data = CardData::featured(address, this.featured.get(*address), is_space);
                    this.render_card(data, theme, cx)
                })
                .collect();
            v_flex()
                .gap(px(16.))
                .child(section_title(title))
                .child(this.render_grid(cards))
        };
        page_column()
            .gap(px(8.))
            .child(hero(
                Icon::Bulb,
                diddy_i18n::t!("Featured by Client"),
                diddy_i18n::t!(
                    "Find and explore public rooms and spaces featured by client provider."
                ),
                theme,
            ))
            .child(
                v_flex()
                    .gap(px(28.))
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
                    )),
            )
            .into_any_element()
    }

    fn render_search_field(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let active = !self.page.query().term.is_empty();
        let loading = active && self.page.status() == &PageStatus::Loading;
        v_flex()
            .gap(px(4.))
            .child(field_label(diddy_i18n::t!("Search"), theme))
            .child(
                h_flex()
                    .h(px(44.))
                    .pl(px(12.))
                    .pr(px(6.))
                    .gap(px(8.))
                    .rounded(radius::CONTROL)
                    .bg(theme.input_background)
                    .border_1()
                    .border_color(theme.input_border)
                    .child(if loading {
                        Spinner::new().size(px(16.)).into_any_element()
                    } else {
                        icon(Icon::Search, px(16.)).into_any_element()
                    })
                    .child(div().flex_1().min_w_0().child(self.term.clone()))
                    .child(if active {
                        pill("explore-search-clear", theme)
                            .child(diddy_i18n::t!("Clear"))
                            .child(icon(Icon::Cross, px(12.)))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.clear_search(window, cx)),
                            )
                    } else {
                        pill("explore-search-enter", theme)
                            .child(diddy_i18n::t!("Enter"))
                            .on_click(cx.listener(|this, _, _, cx| this.search(cx)))
                    }),
            )
            .into_any_element()
    }

    fn render_filters(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let current = self.page.query().room_type;
        let chips = ROOM_TYPES.map(|room_type| {
            chip(
                ElementId::Name(format!("explore-type-{}", room_type_label(room_type)).into()),
                room_type_label(room_type),
                room_type == current,
                Tone::Success,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let request = this.page.set_room_type(room_type);
                this.send(request, cx);
            }))
        });
        h_flex()
            .gap(px(8.))
            .children(chips)
            .child(div().flex_1())
            .child(
                pill("explore-limit", theme)
                    .child(page_limit_label(self.page.query().limit))
                    .child(icon(Icon::ChevronBottom, px(12.)))
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        this.limit_menu = Some(event.position());
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn render_results(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let body: AnyElement = match self.page.status() {
            PageStatus::Loading => h_flex()
                .justify_center()
                .py(px(48.))
                .child(Spinner::new())
                .into_any_element(),
            PageStatus::Failed(error) => note(Tone::Critical, theme)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(diddy_i18n::t!("Could not load the public rooms")),
                )
                .child(error.clone())
                .child(
                    h_flex().child(
                        Button::new("explore-retry", diddy_i18n::t!("Retry"))
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(request) = this.page.retry() {
                                    this.send(request, cx);
                                }
                            })),
                    ),
                )
                .into_any_element(),
            PageStatus::Loaded if self.page.rooms().is_empty() => card(theme)
                .items_center()
                .py(px(32.))
                .gap(px(8.))
                .child(icon(Icon::Info, px(20.)))
                .child(
                    div()
                        .text_size(px(font_size::BODY))
                        .child(diddy_i18n::t!("No communities found!")),
                )
                .into_any_element(),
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
                        .child(div().flex_1())
                        .child(
                            Button::new("explore-next", diddy_i18n::t!("Next Page"))
                                .primary()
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
            .gap(px(16.))
            .child(
                v_flex()
                    .gap(px(12.))
                    .child(section_title(results_title(&self.page.query().term)))
                    .child(self.render_filters(theme, cx)),
            )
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
            menu = menu.item(limit.to_string(), None, false, move |_, _, cx| {
                view.update(cx, |this, cx| {
                    this.limit_menu = None;
                    let request = this.page.set_limit(limit);
                    this.send(request, cx);
                })
                .ok();
            });
        }
        Some(menu)
    }
}

impl Render for ExploreView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (header, column) = match self.target.clone() {
            ExploreTarget::Featured => (None, self.render_featured(&theme, cx)),
            ExploreTarget::Server(server) => {
                let searching = !self.page.query().term.is_empty();
                let header = if searching {
                    page_header(Icon::Search, diddy_i18n::t!("Search"), cx)
                } else {
                    page_header(Icon::Server, SharedString::from(server), cx)
                };
                let column = page_column()
                    .gap(px(24.))
                    .child(self.render_search_field(&theme, cx))
                    .child(self.render_results(&theme, cx))
                    .into_any_element();
                (Some(header), column)
            }
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(header)
            .child(
                page_body("explore-body")
                    .track_scroll(&self.scroll)
                    .child(column),
            )
            .children(self.render_limit_menu(cx))
    }
}
