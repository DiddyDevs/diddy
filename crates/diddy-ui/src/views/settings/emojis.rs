//! Settings → Emojis & Stickers: the user's own pack and the packs that work
//! in every room.

use diddy_core::StickerPack;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, button, card, error_line, fs, row, section};
use crate::components::{h_flex, icon};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

#[derive(Default)]
pub struct EmojisState {
    /// `None` while loading.
    packs: Option<Result<Vec<StickerPack>, SharedString>>,
    error: Option<SharedString>,
}

impl EmojisState {
    pub fn refresh(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        self.packs = None;
        self.error = None;
        let request = state.read(cx).core().sticker_packs(None);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.emojis.packs = Some(result.map_err(|e| format!("{e:#}").into()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl SettingsView {
    pub(super) fn emojis_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let packs: Vec<StickerPack> = match &self.emojis.packs {
            Some(Ok(packs)) => packs.clone(),
            _ => Vec::new(),
        };
        let user_pack = packs.iter().find(|pack| pack.room_id.is_none());
        let room_packs: Vec<&StickerPack> =
            packs.iter().filter(|pack| pack.room_id.is_some()).collect();

        let pack_name = user_pack
            .map(|pack| pack.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Unknown".to_owned());
        let view = button(
            cx,
            "view-user-pack",
            "View",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| {
                this.emojis.error = Some(
                    diddy_core::not_implemented(
                        "Editing the emoji pack",
                        diddy_core::planned::issue::EMOJI_PACKS,
                    )
                    .to_string()
                    .into(),
                );
                cx.notify();
            }),
        );
        let default_pack = section(
            "Default Pack",
            vec![card(
                cx,
                vec![
                    h_flex()
                        .w_full()
                        .px(px(16.))
                        .py(px(14.))
                        .gap(px(16.))
                        .child(icon(Icon::Sticker, px(24.)).filled(true))
                        .child(
                            div()
                                .flex_1()
                                .text_size(fs(13.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(pack_name),
                        )
                        .child(view)
                        .into_any_element(),
                ],
            )],
        );

        let options: Vec<SharedString> = if room_packs.is_empty() {
            vec!["Select".into()]
        } else {
            room_packs
                .iter()
                .map(|pack| pack.name.clone().into())
                .collect()
        };
        let ids: Vec<Option<String>> = room_packs.iter().map(|pack| pack.room_id.clone()).collect();
        let view = cx.weak_entity();
        let select = kit::select(
            cx,
            window,
            "pack-select",
            &options,
            usize::MAX,
            move |index, _, cx| {
                let Some(Some(room_id)) = ids.get(index).cloned() else {
                    return;
                };
                view.update(cx, |this, cx| {
                    let request = this.state.read(cx).core().set_global_pack(room_id, true);
                    cx.spawn(async move |this, cx| {
                        let result = request.await;
                        this.update(cx, |this, cx| {
                            this.emojis.error = result.err().map(|e| format!("{e:#}").into());
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                })
                .ok();
            },
        );
        let mut favorites = vec![row(
            cx,
            "Select Pack",
            Some("Pick emojis and stickers pack from rooms to use in all rooms.".into()),
            Some(select),
        )];
        for pack in room_packs.iter().filter(|pack| pack.global) {
            favorites.push(row(cx, pack.name.clone(), None, None));
        }
        let mut sections = vec![
            default_pack,
            section("Favorite Packs", vec![card(cx, favorites)]),
        ];
        let error = self
            .emojis
            .error
            .clone()
            .or_else(|| match &self.emojis.packs {
                Some(Err(error)) => Some(error.clone()),
                _ => None,
            });
        if let Some(error) = error {
            sections.push(
                div()
                    .px(px(2.))
                    .child(error_line(cx, error))
                    .into_any_element(),
            );
        }
        let _ = &theme;
        sections
    }
}
