//! Settings → Emojis & Stickers: the user's own pack and the packs that work
//! in every room.

use diddy_core::StickerPack;
use diddy_core::stickers::PERSONAL_PACK;
use diddy_core::user_pack::{PackImage, suggest_shortcode};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, ImageSource, PathPromptOptions, SharedString, Window, div, px,
};

use super::SettingsView;
use super::kit::{
    self, Tone, button, card, disabled_button, error_line, fs, hint, row, row_between, section,
};
use crate::components::{h_flex, icon};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::img;

/// Size of a picture in the pack editor, in logical pixels.
const PICTURE: f32 = 32.;

#[derive(Default)]
pub struct EmojisState {
    /// `None` while loading.
    packs: Option<Result<Vec<StickerPack>, SharedString>>,
    error: Option<SharedString>,
    /// The user's pack is open for editing ("View").
    editing: bool,
    /// The pictures of the user's pack as the server has them; `None` while
    /// loading.
    images: Option<Result<Vec<PackImage>, SharedString>>,
    /// An upload or removal is running.
    busy: bool,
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
        if self.editing {
            self.load_images(state, cx);
        }
    }

    /// Reads the user's pack from the server, which knows a change at once.
    fn load_images(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        let request = state.read(cx).core().user_pack_images();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.emojis.images = Some(result.map_err(|e| format!("{e:#}").into()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl SettingsView {
    /// "Upload": picks a picture and adds it under a shortcode from its name.
    fn add_pack_image(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.emojis.error =
                            Some(format!("Could not open the file dialog: {err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(_) => None,
            };
            let Some(path) = path else {
                return;
            };
            this.update(cx, |this, cx| {
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let taken: Vec<String> = match &this.emojis.images {
                    Some(Ok(images)) => images.iter().map(|i| i.shortcode.clone()).collect(),
                    _ => Vec::new(),
                };
                let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
                let shortcode = suggest_shortcode(&file_name, &taken);
                let request = this
                    .state
                    .read(cx)
                    .core()
                    .add_user_pack_image(shortcode, path);
                this.run_pack_edit(request, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Runs an upload or removal, then reloads the pack.
    fn run_pack_edit(&mut self, request: diddy_core::CoreFuture<()>, cx: &mut Context<Self>) {
        self.emojis.busy = true;
        self.emojis.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.emojis.busy = false;
                let state = this.state.clone();
                this.emojis.refresh(&state, cx);
                // After the refresh, which clears the error line.
                this.emojis.error = result.err().map(|e| format!("{e:#}").into());
            })
            .ok();
        })
        .detach();
    }

    /// The pictures of the user's pack with Upload and Remove.
    fn pack_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.emojis.busy;
        let upload = if busy {
            disabled_button(cx, "pack-upload", "Upload", Tone::Primary)
        } else {
            button(
                cx,
                "pack-upload",
                "Upload",
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.add_pack_image(cx)),
            )
        };
        let mut rows = vec![row(
            cx,
            "Add Emoji",
            Some("PNG, JPG, GIF or WebP. The file name becomes its shortcode.".into()),
            Some(upload.into_any_element()),
        )];
        match &self.emojis.images {
            None => rows.push(hint(cx, "Loading…")),
            Some(Err(_)) => {}
            Some(Ok(images)) if images.is_empty() => {
                rows.push(hint(cx, "No emojis yet."));
            }
            Some(Ok(images)) => {
                for (index, image) in images.clone().into_iter().enumerate() {
                    let picture = crate::images::thumbnail(
                        &image.mxc_uri,
                        PICTURE as u32,
                        Some(cx.entity_id()),
                        cx,
                    );
                    let before = div()
                        .size(px(PICTURE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(
                            picture.map(|image| img(ImageSource::from(image)).size(px(PICTURE))),
                        )
                        .into_any_element();
                    let remove = if busy {
                        disabled_button(cx, ("pack-remove", index), "Remove", Tone::Critical)
                    } else {
                        let shortcode = image.shortcode.clone();
                        button(
                            cx,
                            ("pack-remove", index),
                            "Remove",
                            Tone::Critical,
                            cx.listener(move |this, _, _, cx| {
                                let request = this
                                    .state
                                    .read(cx)
                                    .core()
                                    .remove_user_pack_image(shortcode.clone());
                                this.run_pack_edit(request, cx);
                            }),
                        )
                    };
                    rows.push(row_between(
                        cx,
                        Some(before),
                        format!(":{}:", image.shortcode),
                        None,
                        Some(remove.into_any_element()),
                    ));
                }
            }
        }
        card(cx, rows)
    }

    pub(super) fn emojis_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let packs: Vec<StickerPack> = match &self.emojis.packs {
            Some(Ok(packs)) => packs.clone(),
            _ => Vec::new(),
        };
        let user_pack = packs.iter().find(|pack| pack.room_id.is_none());
        let room_packs: Vec<&StickerPack> =
            packs.iter().filter(|pack| pack.room_id.is_some()).collect();

        let pack_name = default_pack_name(user_pack);
        let view = button(
            cx,
            "view-user-pack",
            if self.emojis.editing { "Hide" } else { "View" },
            Tone::Secondary,
            cx.listener(|this, _, _, cx| {
                this.emojis.editing = !this.emojis.editing;
                if this.emojis.editing {
                    this.emojis.images = None;
                    let state = this.state.clone();
                    this.emojis.load_images(&state, cx);
                }
                cx.notify();
            }),
        );
        let mut default_cards = vec![card(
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
        )];
        if self.emojis.editing {
            default_cards.push(self.pack_editor(cx));
        }
        let default_pack = section("Default Pack", default_cards);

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
            })
            .or_else(|| match &self.emojis.images {
                Some(Err(error)) if self.emojis.editing => Some(error.clone()),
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
        sections
    }
}

/// The name on the "Default Pack" card: the user's own pack by its name, and
/// "Personal Pack" while it has no name or no images yet (it is only listed
/// once it has some), never "Unknown".
fn default_pack_name(user_pack: Option<&StickerPack>) -> String {
    user_pack
        .map(|pack| pack.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(PERSONAL_PACK)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_pack_is_named_personal_pack_until_it_has_a_name() {
        assert_eq!(default_pack_name(None), "Personal Pack");
        let blank = StickerPack {
            name: "  ".to_owned(),
            ..Default::default()
        };
        assert_eq!(default_pack_name(Some(&blank)), "Personal Pack");
        let named = StickerPack {
            name: "Cats".to_owned(),
            ..Default::default()
        };
        assert_eq!(default_pack_name(Some(&named)), "Cats");
    }
}
