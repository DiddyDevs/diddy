use std::cell::OnceCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, EventEmitter, Focusable, FontWeight, HighlightStyle,
    ScrollStrategy, SharedString, StyledText, UniformListScrollHandle, Window, actions, div, hsla,
    px, uniform_list,
};

use crate::components::{Avatar, InputEvent, TextInput, h_flex, icon, unread_badge, v_flex};
use crate::icons::Icon;
use crate::search_model::{
    SwitchItem, SwitchKind, SwitchQuery, match_ranges, parse_switch_query, step_selection,
    switch_results,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

actions!(
    diddy,
    [
        /// Opens the quick switcher, or closes it if it is open.
        ToggleQuickSearch
    ]
);

/// The switcher is done: something was opened or the user went away.
pub struct QuickSearchClosed;

pub struct QuickSearch {
    state: Entity<AppState>,
    input: Entity<TextInput>,
    /// The entry Enter opens, an index into the current results.
    selected: usize,
    results: OnceCell<Rc<(Vec<SwitchItem>, SwitchQuery)>>,
    rooms_spaces_revision: u64,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<QuickSearchClosed> for QuickSearch {}

impl QuickSearch {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let rooms_spaces_revision = state.read(cx).rooms_spaces_revision;
        cx.observe(&state, |this, state, cx| {
            let revision = state.read(cx).rooms_spaces_revision;
            if this.rooms_spaces_revision != revision {
                this.rooms_spaces_revision = revision;
                this.results.take();
                cx.notify();
            }
        })
        .detach();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Search"))
                .bare(true)
                .text_size(22.);
            // Down arrives as an event instead of moving the cursor.
            input.set_intercept(true);
            input
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.results.take();
                    this.selected = 0;
                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
                InputEvent::PressDown | InputEvent::PressTab => this.step(1, cx),
                InputEvent::PressUp => this.step(-1, cx),
                InputEvent::PressEnter { .. } => this.open_selected(cx),
                InputEvent::PressEscape => cx.emit(QuickSearchClosed),
                _ => {}
            },
        )
        .detach();
        input.focus_handle(cx).focus(window, cx);
        Self {
            state,
            input,
            selected: 0,
            results: OnceCell::new(),
            rooms_spaces_revision,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn results(&self, cx: &Context<Self>) -> Rc<(Vec<SwitchItem>, SwitchQuery)> {
        self.results
            .get_or_init(|| {
                let state = self.state.read(cx);
                let query = parse_switch_query(self.input.read(cx).value());
                Rc::new((switch_results(&state.rooms, &state.spaces, &query), query))
            })
            .clone()
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.results(cx).0.len();
        self.selected = step_selection(self.selected, delta, len);
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let cached = self.results(cx);
        if let Some(item) = cached.0.get(self.selected) {
            self.open(item.id.clone(), cx);
        }
    }

    fn open(&mut self, id: String, cx: &mut Context<Self>) {
        // Moves the rail to where the room is listed; a space opens its list.
        self.state.update(cx, |state, cx| state.reveal_room(id, cx));
        cx.emit(QuickSearchClosed);
    }

    fn render_item(
        &self,
        index: usize,
        item: &SwitchItem,
        marks: &[&str],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = index == self.selected;
        let leading = match item.kind {
            SwitchKind::Direct | SwitchKind::Space => {
                let avatar = Avatar::new(item.name.clone())
                    .seed(item.avatar_seed.clone())
                    .image(item.avatar_url.clone())
                    .tinted()
                    .size(px(24.));
                if item.kind == SwitchKind::Space {
                    avatar.radius(radius::CONTROL).into_any_element()
                } else {
                    avatar.into_any_element()
                }
            }
            SwitchKind::Room => div()
                .size(px(24.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(icon(
                    match (item.is_encrypted, item.is_public) {
                        (_, true) => Icon::HashGlobe,
                        (true, false) => Icon::HashLock,
                        _ => Icon::Hash,
                    },
                    px(16.),
                ))
                .into_any_element(),
        };
        let mark = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.25)),
            ..Default::default()
        };
        let marked = |text: String| {
            let ranges = match_ranges(&text, marks.iter().copied());
            StyledText::new(text).with_highlights(ranges.into_iter().map(|range| (range, mark)))
        };
        let quiet = theme.foreground.opacity(0.6);
        let id = item.id.clone();
        // The top-level space sits at the end like a chat's server; a nearer
        // space it is listed in follows the name.
        let inline_parent = item
            .parent
            .clone()
            .filter(|parent| item.top_space.as_ref() != Some(parent));
        let trailing = item.server.clone().or_else(|| item.top_space.clone());
        h_flex()
            .id(ElementId::NamedInteger(
                "quick-search-item".into(),
                index as u64,
            ))
            .h(px(40.))
            .flex_none()
            .px(px(8.))
            .gap(px(8.))
            .rounded(radius::ROW)
            .cursor_pointer()
            .when(selected, |el| el.bg(theme.list_active))
            .hover(|el| el.bg(theme.list_hover))
            .child(leading)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CALLOUT))
                            .child(marked(item.name.clone())),
                    )
                    .children(item.username.clone().map(|username| {
                        div()
                            .flex_none()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(quiet)
                            .child(marked(format!("@{username}")))
                    }))
                    .children(inline_parent.map(|parent| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(quiet)
                            .child(format!("— {parent}"))
                    })),
            )
            .children(trailing.map(|trailing| {
                div()
                    .min_w_0()
                    .max_w(px(200.))
                    .truncate()
                    .text_size(fs(font_size::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(quiet)
                    .child(trailing)
            }))
            .children((item.unread.notifications > 0).then(|| {
                unread_badge(
                    Some(crate::rail::badge_label(item.unread.notifications).into()),
                    item.unread.highlights > 0,
                    theme,
                )
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open(id.clone(), cx)))
            .into_any_element()
    }
}

impl Render for QuickSearch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Spotlight-like: in the upper part of the window, not its middle.
        let height = window.viewport_size().height;
        let top = (height * 0.16).min(px(160.));
        let max_height = (height * 0.7).min(px(520.));
        let list_max_height = (max_height - px(160.)).max(px(120.));
        let theme = cx.theme().clone();
        let cached = self.results(cx);
        let searching = !cached.1.text.is_empty();
        let count = cached.0.len();
        let body = if count == 0 {
            let (title, text): (SharedString, SharedString) = if searching {
                (
                    diddy_i18n::t!("No Match Found").into(),
                    diddy_i18n::t!("No match found for \"{{query}}\".", query = cached.1.text)
                        .into(),
                )
            } else {
                (
                    diddy_i18n::t!("No Rooms").into(),
                    diddy_i18n::t!("You do not have any Rooms to display yet.").into(),
                )
            };
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .py(px(32.))
                .px(px(16.))
                .child(
                    div()
                        .text_size(fs(font_size::CALLOUT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(text),
                )
                .into_any_element()
        } else {
            let list_data = cached.clone();
            let list_theme = theme.clone();
            let rows = uniform_list(
                "quick-search-list",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let (results, query) = &*list_data;
                    let marks: Vec<&str> = if query.text.is_empty() {
                        Vec::new()
                    } else {
                        vec![query.text.as_str()]
                    };
                    range
                        .map(|index| {
                            div()
                                .pb(px(2.))
                                .child(this.render_item(
                                    index,
                                    &results[index],
                                    &marks,
                                    &list_theme,
                                    cx,
                                ))
                                .into_any_element()
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .h(px(count as f32 * 42.).min(list_max_height))
            .w_full();
            v_flex()
                .flex_1()
                .min_h_0()
                .p(px(8.))
                .gap(px(2.))
                .child(
                    div()
                        .flex_none()
                        .px(px(8.))
                        .pb(px(4.))
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(if searching {
                            diddy_i18n::t!("Results")
                        } else {
                            diddy_i18n::t!("Recent")
                        }),
                )
                .child(rows)
                .into_any_element()
        };
        let mac = cfg!(target_os = "macos");
        let hint = h_flex()
            .flex_none()
            .justify_center()
            .flex_wrap()
            .px(px(16.))
            .py(px(10.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(fs(font_size::CAPTION))
            .text_color(theme.muted_foreground)
            .child(diddy_i18n::t!("Type "))
            .child(div().font_weight(FontWeight::BOLD).child("#"))
            .child(diddy_i18n::t!("\u{a0}for rooms,\u{a0}"))
            .child(div().font_weight(FontWeight::BOLD).child("@"))
            .child(diddy_i18n::t!("\u{a0}for DMs and\u{a0}"))
            .child(div().font_weight(FontWeight::BOLD).child("*"))
            .child(diddy_i18n::t!("\u{a0}for spaces. Hotkey:\u{a0}"))
            .child(div().font_weight(FontWeight::BOLD).child(if mac {
                "⌘ + k"
            } else {
                "Ctrl + k"
            }));
        div()
            .id("quick-search")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(top)
            .px(px(16.))
            .bg(hsla(0., 0., 0., if theme.dark { 0.6 } else { 0.4 }))
            .occlude()
            .child(
                v_flex()
                    .w(px(640.))
                    .max_w_full()
                    .max_h(max_height)
                    .overflow_hidden()
                    .rounded(radius::CARD)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.foreground)
                    .shadow_lg()
                    .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(QuickSearchClosed)))
                    .child(
                        h_flex()
                            .flex_none()
                            .h(px(52.))
                            .mx(px(12.))
                            .my(px(8.))
                            .px(px(8.))
                            .gap(px(12.))
                            .child(
                                icon(Icon::Search, px(24.)).color(theme.foreground.opacity(0.55)),
                            )
                            .child(div().flex_1().min_w_0().child(self.input.clone())),
                    )
                    .child(div().h(px(1.)).flex_none().bg(theme.border))
                    .child(body)
                    .child(hint),
            )
    }
}
