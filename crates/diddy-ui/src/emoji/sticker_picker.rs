use std::rc::Rc;

use crate::theme::img;
use diddy_core::{StickerPack, StickerRef};
use gpui::prelude::*;
use gpui::{
    Context, EventEmitter, ImageSource, MouseButton, Render, UniformListScrollHandle, Window, div,
    px, uniform_list,
};

use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::ActiveTheme;

const COLUMNS: usize = 3;
const CELL: f32 = 112.;
const PICTURE: f32 = 96.;
const PACK_ICON: f32 = 28.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StickerPickerEvent {
    Picked(StickerRef),
}

pub struct StickerPicker {
    packs: Vec<Rc<StickerPack>>,
    selected: usize,
    scroll: UniformListScrollHandle,
    /// The packs are still being fetched.
    loading: bool,
    /// Draws its own border and background; off inside the emoji board.
    framed: bool,
}

impl EventEmitter<StickerPickerEvent> for StickerPicker {}

/// The packs the sticker board shows: those with at least one sticker (the
/// core also lists packs that only hold custom emoji).
pub fn sticker_board_packs(packs: Vec<StickerPack>) -> Vec<StickerPack> {
    packs
        .into_iter()
        .filter(|pack| !pack.stickers.is_empty())
        .collect()
}

impl StickerPicker {
    pub fn new(packs: Vec<StickerPack>) -> Self {
        Self {
            packs: sticker_board_packs(packs)
                .into_iter()
                .map(Rc::new)
                .collect(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            loading: false,
            framed: true,
        }
    }

    /// A board whose packs arrive later, see [`StickerPicker::set_packs`].
    pub fn loading() -> Self {
        Self {
            loading: true,
            ..Self::new(Vec::new())
        }
    }

    /// Leaves the border and background to the owner, like the emoji board.
    pub fn unframed(mut self) -> Self {
        self.framed = false;
        self
    }

    pub fn set_packs(&mut self, packs: Vec<StickerPack>, cx: &mut Context<Self>) {
        self.packs = sticker_board_packs(packs)
            .into_iter()
            .map(Rc::new)
            .collect();
        self.selected = 0;
        self.loading = false;
        cx.notify();
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .py(px(60.))
            .px_4()
            .gap_3()
            .items_center()
            .justify_center()
            .text_color(theme.foreground)
            .child(icon(Icon::Sticker, px(32.)))
            .child(div().child(diddy_i18n::t!("No Sticker Packs!")))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .text_center()
                    .child(diddy_i18n::t!(
                        "Add stickers from user, room or space settings."
                    )),
            )
    }
}

impl Render for StickerPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = Some(cx.entity_id());
        let theme = cx.theme().clone();
        let frame = v_flex()
            .w(px(CELL * COLUMNS as f32 + 24.))
            .p_3()
            .gap_2()
            .when(self.framed, |el| {
                el.rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
            });
        if self.loading {
            return frame
                .child(
                    div()
                        .h(px(CELL * 2.5))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::components::Spinner::new()),
                )
                .into_any_element();
        }
        if self.packs.is_empty() {
            return frame.child(self.render_empty(cx)).into_any_element();
        }
        let selected = self.selected.min(self.packs.len() - 1);
        let owner = cx.entity();

        let tabs = self
            .packs
            .iter()
            .enumerate()
            .map(|(index, pack)| {
                let owner = owner.clone();
                let picture = pack
                    .avatar_for_stickers()
                    .and_then(|uri| crate::images::thumbnail(uri, PACK_ICON as u32, view, cx));
                let name = pack.label().to_owned();
                div()
                    .id(("sticker-pack", index))
                    .size(px(PACK_ICON + 8.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .when(index == selected, |el| el.bg(theme.list_active))
                    .hover(|el| el.bg(theme.list_hover))
                    .tooltip(move |_, cx| Tooltip::text(name.clone(), cx))
                    .child(match picture {
                        Some(image) => img(ImageSource::from(image))
                            .size(px(PACK_ICON))
                            .into_any_element(),
                        None => icon(Icon::Sticker, px(20.)).into_any_element(),
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        owner.update(cx, |this, cx| {
                            this.selected = index;
                            this.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                            cx.notify();
                        });
                    })
            })
            .collect::<Vec<_>>();

        let pack = self.packs[selected].clone();
        let pack_name = pack.label().to_owned();
        let row_count = pack.stickers.len().div_ceil(COLUMNS);
        let owner_for_rows = owner.clone();
        let list_hover = theme.list_hover;
        let row_list = uniform_list("sticker-grid", row_count, move |rows, _window, cx| {
            rows.map(|row| {
                let start = row * COLUMNS;
                let end = (start + COLUMNS).min(pack.stickers.len());
                h_flex()
                    .h(px(CELL))
                    .children((start..end).map(|index| {
                        let sticker = &pack.stickers[index];
                        let owner = owner_for_rows.clone();
                        let picked = sticker.clone();
                        let label = sticker.body.clone();
                        let picture =
                            crate::images::thumbnail(&sticker.mxc_uri, PICTURE as u32, view, cx);
                        div()
                            .id(("sticker", index))
                            .size(px(CELL))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |el| el.bg(list_hover))
                            .tooltip(move |_, cx| Tooltip::text(label.clone(), cx))
                            .children(
                                picture
                                    .map(|image| img(ImageSource::from(image)).size(px(PICTURE))),
                            )
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let picked = picked.clone();
                                owner.update(cx, |_, cx| {
                                    cx.emit(StickerPickerEvent::Picked(picked))
                                });
                            })
                    }))
                    .into_any_element()
            })
            .collect::<Vec<_>>()
        })
        .h(px(CELL * 2.5))
        .track_scroll(&self.scroll);

        frame
            .child(
                h_flex()
                    .id("sticker-packs")
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(pack_name),
            )
            .child(row_list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(id: &str, stickers: usize, emoticons: usize) -> StickerPack {
        let image = StickerRef {
            mxc_uri: "mxc://s/x".into(),
            ..StickerRef::default()
        };
        StickerPack {
            id: id.into(),
            stickers: vec![image.clone(); stickers],
            emoticons: vec![image; emoticons],
            ..StickerPack::default()
        }
    }

    #[test]
    fn board_shows_only_packs_with_stickers() {
        let packs = sticker_board_packs(vec![pack("a", 1, 0), pack("b", 0, 3), pack("c", 2, 2)]);
        let ids: Vec<_> = packs.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
    }
}
