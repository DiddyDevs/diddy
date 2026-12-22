//! Searchable, virtualized emoji picker.

use std::path::PathBuf;

use emojis::{Emoji, SkinTone};
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, KeyDownEvent, MouseButton, Render, UniformListScrollHandle,
    Window, div, px, uniform_list,
};

use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::theme::ActiveTheme;

use super::{
    EmojiCategory, EmojiMatch, cached_recents, group_for_tab, prepare_recents, record_recent,
    search_with_skin_tone,
};

const COLUMNS: usize = 8;
const CATEGORIES: [(EmojiCategory, &str); 10] = [
    (EmojiCategory::Recent, diddy_i18n::t_mark!("Recent")),
    (EmojiCategory::Smileys, diddy_i18n::t_mark!("Smileys")),
    (EmojiCategory::People, diddy_i18n::t_mark!("People")),
    (EmojiCategory::Animals, diddy_i18n::t_mark!("Animals")),
    (EmojiCategory::Food, diddy_i18n::t_mark!("Food")),
    (EmojiCategory::Activities, diddy_i18n::t_mark!("Activities")),
    (EmojiCategory::Travel, diddy_i18n::t_mark!("Travel")),
    (EmojiCategory::Objects, diddy_i18n::t_mark!("Objects")),
    (EmojiCategory::Symbols, diddy_i18n::t_mark!("Symbols")),
    (EmojiCategory::Flags, diddy_i18n::t_mark!("Flags")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmojiPickerEvent {
    Picked(String),
    Dismissed,
}

pub struct EmojiPicker {
    search_input: Entity<TextInput>,
    query: String,
    category: EmojiCategory,
    skin_tone: SkinTone,
    recents_path: PathBuf,
    selected: usize,
    hovered: Option<&'static Emoji>,
    /// Cached search/category list so hovering between tiles does not re-scan
    /// every emoji on every mouse move.
    cached_results: Option<std::rc::Rc<Vec<EmojiMatch>>>,
    scroll_handle: UniformListScrollHandle,
    /// Draws its own border and background; off inside the emoji board.
    framed: bool,
}

impl EventEmitter<EmojiPickerEvent> for EmojiPicker {}

impl EmojiPicker {
    pub fn new(path: impl Into<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input =
            cx.new(|cx| TextInput::new(window, cx).placeholder(diddy_i18n::t!("Search emoji")));
        cx.subscribe(&search_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = this.search_input.read(cx).value().to_owned();
                this.selected = 0;
                this.cached_results = None;
                cx.notify();
            }
        })
        .detach();
        let recents_path = path.into();
        prepare_recents(recents_path.clone(), cx);
        Self {
            search_input,
            query: String::new(),
            category: EmojiCategory::Smileys,
            skin_tone: SkinTone::Default,
            recents_path,
            selected: 0,
            hovered: None,
            cached_results: None,
            scroll_handle: UniformListScrollHandle::new(),
            framed: true,
        }
    }

    /// Leaves the border and background to the owner, like the emoji board.
    pub fn unframed(mut self) -> Self {
        self.framed = false;
        self
    }

    /// Puts the search field in focus.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::Focusable as _;
        self.search_input.focus_handle(cx).focus(window, cx);
    }

    fn cached_results(&mut self, cx: &mut App) -> std::rc::Rc<Vec<EmojiMatch>> {
        if let Some(cached) = &self.cached_results {
            return cached.clone();
        }
        let computed = std::rc::Rc::new(self.results(cx));
        self.cached_results = Some(computed.clone());
        computed
    }

    fn results(&self, cx: &mut App) -> Vec<EmojiMatch> {
        if !self.query.trim().is_empty() {
            return search_with_skin_tone(&self.query, 200, self.skin_tone);
        }
        if self.category == EmojiCategory::Recent {
            return cached_recents(self.recents_path.clone(), cx)
                .into_iter()
                .filter_map(|emoji| emojis::get(&emoji))
                .map(|emoji| EmojiMatch {
                    emoji,
                    shortcode: emoji.shortcode().unwrap_or(""),
                    score: 0,
                })
                .collect();
        }
        let Some(group) = group_for_tab(self.category) else {
            return Vec::new();
        };
        group
            .emojis()
            .filter_map(|emoji| {
                let selected = if self.skin_tone == SkinTone::Default {
                    emoji
                } else {
                    emoji.with_skin_tone(self.skin_tone).unwrap_or(emoji)
                };
                Some(EmojiMatch {
                    emoji: selected,
                    shortcode: selected.shortcode().or(emoji.shortcode())?,
                    score: 0,
                })
            })
            .collect()
    }

    fn pick(&mut self, emoji: &Emoji, cx: &mut Context<Self>) {
        let value = emoji.as_str().to_owned();
        record_recent(self.recents_path.clone(), &value, cx);
        self.cached_results = None;
        cx.emit(EmojiPickerEvent::Picked(value));
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let results = self.cached_results(cx);
        let count = results.len();
        match key {
            "up" if count > 0 => {
                self.selected = self.selected.saturating_sub(COLUMNS);
                cx.notify();
            }
            "down" if count > 0 => {
                self.selected = (self.selected + COLUMNS).min(count.saturating_sub(1));
                cx.notify();
            }
            "left" if count > 0 => {
                self.selected = self.selected.saturating_sub(1);
                cx.notify();
            }
            "right" if count > 0 => {
                self.selected = (self.selected + 1).min(count.saturating_sub(1));
                cx.notify();
            }
            "enter" if count > 0 => {
                if let Some(result) = results.get(self.selected) {
                    let emoji = result.emoji;
                    self.pick(emoji, cx);
                }
            }
            "escape" => cx.emit(EmojiPickerEvent::Dismissed),
            _ => {}
        }
        let _ = window;
    }
}

impl Render for EmojiPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let results = self.cached_results(cx);
        let theme = cx.theme();
        let row_count = results.len().div_ceil(COLUMNS);
        let selected = self.selected;
        let owner = cx.entity();
        let categories = CATEGORIES.into_iter().map(|(category, label)| {
            let active = self.category == category && self.query.is_empty();
            let owner = owner.clone();
            div()
                .id(label)
                .px_2()
                .py_1()
                .rounded_md()
                .text_xs()
                .text_color(if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .bg(if active {
                    theme.list_active
                } else {
                    theme.background
                })
                .child(diddy_i18n::text(label))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    owner.update(cx, |this, cx| {
                        this.category = category;
                        this.selected = 0;
                        this.cached_results = None;
                        cx.notify();
                    });
                })
        });
        let owner_for_rows = owner.clone();
        let row_list = uniform_list("emoji-grid", row_count, move |rows, _window, cx| {
            rows.map(|row| {
                let start = row * COLUMNS;
                let end = (start + COLUMNS).min(results.len());
                let cells = (start..end).map(|index| {
                    let hit = results[index];
                    let owner = owner_for_rows.clone();
                    let hover_owner = owner.clone();
                    let chosen = index == selected;
                    div()
                        .id(index)
                        .w(px(36.))
                        .h(px(36.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .text_lg()
                        .bg(if chosen {
                            cx.theme().list_active
                        } else {
                            cx.theme().background
                        })
                        .child(hit.emoji.as_str())
                        .on_hover(move |hovered, _, cx| {
                            hover_owner.update(cx, |this, cx| {
                                let next = if *hovered {
                                    Some(hit.emoji)
                                } else if this.hovered == Some(hit.emoji) {
                                    None
                                } else {
                                    this.hovered
                                };
                                if next != this.hovered {
                                    this.hovered = next;
                                    cx.notify();
                                }
                            });
                        })
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            owner.update(cx, |this, cx| this.pick(hit.emoji, cx));
                        })
                });
                h_flex().gap_1().children(cells).into_any_element()
            })
            .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll_handle)
        .h(px(220.));

        let preview = self.hovered.map(|emoji| {
            let shortcode = emoji.shortcode().unwrap_or("");
            format!("{}  :{}:", emoji.name(), shortcode)
        });
        let tones = [
            (SkinTone::Default, diddy_i18n::t!("Default")),
            (SkinTone::Light, diddy_i18n::t!("Light")),
            (SkinTone::MediumLight, diddy_i18n::t!("Medium light")),
            (SkinTone::Medium, diddy_i18n::t!("Medium")),
            (SkinTone::MediumDark, diddy_i18n::t!("Medium dark")),
            (SkinTone::Dark, diddy_i18n::t!("Dark")),
        ];
        let tone_selector =
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(tones.into_iter().map(|(tone, label)| {
                    let owner = owner.clone();
                    let active = self.skin_tone == tone;
                    div()
                        .id(label)
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_xs()
                        .bg(if active {
                            theme.list_active
                        } else {
                            theme.background
                        })
                        .text_color(if active {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        })
                        .child(label)
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            owner.update(cx, |this, cx| {
                                this.skin_tone = tone;
                                this.selected = 0;
                                this.cached_results = None;
                                cx.notify();
                            });
                        })
                }));

        v_flex()
            .key_context("EmojiPicker")
            .on_key_down(cx.listener(Self::handle_key))
            .w(px(360.))
            .p_3()
            .gap_2()
            .when(self.framed, |el| {
                el.rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
            })
            .child(self.search_input.clone())
            .child(h_flex().gap_1().flex_wrap().children(categories))
            .child(tone_selector)
            .child(row_list)
            .child(
                div()
                    .h(px(18.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(preview.unwrap_or_default()),
            )
    }
}
