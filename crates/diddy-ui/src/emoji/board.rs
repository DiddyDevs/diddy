//! The emoji board of the composer: an "Emoji" and a "Sticker" tab, like the
//! previous client's. Emoji go into the text, a click on a sticker sends it.

use diddy_core::{StickerPack, StickerRef};
use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, FontWeight, Window, div, px};

use super::{EmojiPicker, EmojiPickerEvent, StickerPicker, StickerPickerEvent};
use crate::components::{h_flex, v_flex};
use crate::theme::{ActiveTheme as _, font_size, radius};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardTab {
    Emoji,
    Sticker,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmojiBoardEvent {
    Emoji(String),
    Sticker(StickerRef),
    Dismissed,
}

pub struct EmojiBoard {
    tab: BoardTab,
    emoji: Entity<EmojiPicker>,
    stickers: Entity<StickerPicker>,
}

impl EventEmitter<EmojiBoardEvent> for EmojiBoard {}

impl EmojiBoard {
    pub fn new(
        tab: BoardTab,
        recents: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let emoji = cx.new(|cx| EmojiPicker::new(recents, window, cx).unframed());
        cx.subscribe(&emoji, |_, _, event: &EmojiPickerEvent, cx| {
            cx.emit(match event {
                EmojiPickerEvent::Picked(emoji) => EmojiBoardEvent::Emoji(emoji.clone()),
                EmojiPickerEvent::Dismissed => EmojiBoardEvent::Dismissed,
            });
        })
        .detach();
        let stickers = cx.new(|_| StickerPicker::loading().unframed());
        cx.subscribe(&stickers, |_, _, event: &StickerPickerEvent, cx| {
            let StickerPickerEvent::Picked(sticker) = event;
            cx.emit(EmojiBoardEvent::Sticker(sticker.clone()));
        })
        .detach();
        if tab == BoardTab::Emoji {
            emoji.update(cx, |picker, cx| picker.focus_search(window, cx));
        }
        Self {
            tab,
            emoji,
            stickers,
        }
    }

    pub fn tab(&self) -> BoardTab {
        self.tab
    }

    pub fn show(&mut self, tab: BoardTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == BoardTab::Emoji {
            self.emoji
                .update(cx, |picker, cx| picker.focus_search(window, cx));
        }
        cx.notify();
    }

    pub fn set_packs(&mut self, packs: Vec<StickerPack>, cx: &mut Context<Self>) {
        self.stickers
            .update(cx, |stickers, cx| stickers.set_packs(packs, cx));
    }
}

impl Render for EmojiBoard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let tab = |id: &'static str, label: &'static str, which: BoardTab| {
            let active = self.tab == which;
            let hover = theme.list_hover;
            div()
                .id(id)
                .h(px(28.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded_full()
                .cursor_pointer()
                .text_size(px(font_size::BODY))
                .font_weight(FontWeight::MEDIUM)
                .when(active, |el| {
                    el.bg(theme.foreground.opacity(0.10))
                        .text_color(theme.foreground)
                })
                .when(!active, |el| {
                    el.text_color(theme.foreground.opacity(0.65))
                        .hover(move |el| el.bg(hover))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| this.show(which, window, cx)))
        };
        v_flex()
            // Clicks and scrolling stay off the timeline underneath.
            .occlude()
            .rounded(radius::PANEL)
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow(vec![gpui::BoxShadow {
                color: theme.shadow,
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(16.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                h_flex()
                    .h(px(44.))
                    .px(px(12.))
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(tab("board-emoji", "Emoji", BoardTab::Emoji))
                    .child(tab("board-sticker", "Sticker", BoardTab::Sticker)),
            )
            .child(match self.tab {
                BoardTab::Emoji => self.emoji.clone().into_any_element(),
                BoardTab::Sticker => self.stickers.clone().into_any_element(),
            })
    }
}
