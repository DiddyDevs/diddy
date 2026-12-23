//! The board above the composer: emoji and stickers, a tab each.

use diddy_core::{StickerPack, StickerRef};
use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, Window, div, px};

use super::{
    CustomEmojiPicked, EmojiPicker, EmojiPickerEvent, StickerPicker, StickerPickerEvent, ui,
};
use crate::components::{SegmentedControl, h_flex, motion, v_flex};
use crate::theme::ActiveTheme as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardTab {
    Emoji,
    Sticker,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmojiBoardEvent {
    Emoji(String),
    CustomEmoji(CustomEmojiPicked),
    Sticker(StickerRef),
    TabChanged(BoardTab),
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
        // The button that opens the board is under the pointer.
        crate::components::cover_tooltips(window);
        let emoji = cx.new(|cx| EmojiPicker::new(recents, window, cx).unframed());
        cx.subscribe(&emoji, |_, _, event: &EmojiPickerEvent, cx| {
            cx.emit(match event {
                EmojiPickerEvent::Picked(emoji) => EmojiBoardEvent::Emoji(emoji.clone()),
                EmojiPickerEvent::Dismissed => EmojiBoardEvent::Dismissed,
            });
        })
        .detach();
        cx.subscribe(&emoji, |_, _, event: &CustomEmojiPicked, cx| {
            cx.emit(EmojiBoardEvent::CustomEmoji(event.clone()));
        })
        .detach();
        let stickers = cx.new(|cx| StickerPicker::loading(window, cx).unframed());
        cx.subscribe(&stickers, |_, _, event: &StickerPickerEvent, cx| {
            let StickerPickerEvent::Picked(sticker) = event;
            cx.emit(EmojiBoardEvent::Sticker(sticker.clone()));
        })
        .detach();
        let this = Self {
            tab,
            emoji,
            stickers,
        };
        this.focus_search(window, cx);
        this
    }

    pub fn tab(&self) -> BoardTab {
        self.tab
    }

    fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab {
            BoardTab::Emoji => self
                .emoji
                .update(cx, |picker, cx| picker.focus_search(window, cx)),
            BoardTab::Sticker => self
                .stickers
                .update(cx, |picker, cx| picker.focus_search(window, cx)),
        }
    }

    pub fn show(&mut self, tab: BoardTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.focus_search(window, cx);
        cx.emit(EmojiBoardEvent::TabChanged(tab));
        cx.notify();
    }

    /// The packs of the room: custom emoji and stickers.
    pub fn set_packs(&mut self, packs: Vec<StickerPack>, cx: &mut Context<Self>) {
        self.emoji
            .update(cx, |emoji, cx| emoji.set_packs(&packs, cx));
        self.stickers
            .update(cx, |stickers, cx| stickers.set_packs(packs, cx));
    }
}

impl Render for EmojiBoard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selected = usize::from(self.tab == BoardTab::Sticker);
        let this = cx.weak_entity();
        let tabs = SegmentedControl::new(
            "emoji-board-tab",
            vec![
                diddy_i18n::t!("Emoji").into(),
                diddy_i18n::t!("Stickers").into(),
            ],
            selected,
        )
        .on_select(move |index, window, cx| {
            let tab = if index == 0 {
                BoardTab::Emoji
            } else {
                BoardTab::Sticker
            };
            this.update(cx, |this, cx| this.show(tab, window, cx)).ok();
        });
        let content = v_flex()
            .child(h_flex().flex_none().px(px(8.)).pt(px(8.)).child(tabs))
            .child(match self.tab {
                BoardTab::Emoji => self.emoji.clone().into_any_element(),
                BoardTab::Sticker => self.stickers.clone().into_any_element(),
            });
        motion::appear(
            // Clicks and scrolling stay off the timeline underneath.
            div()
                .occlude()
                // Escape that no tab took for itself.
                .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        cx.emit(EmojiBoardEvent::Dismissed);
                    }
                }))
                .child(ui::frame(content, &theme)),
            "emoji-board",
            motion::QUICK,
            motion::From::Below,
        )
    }
}
