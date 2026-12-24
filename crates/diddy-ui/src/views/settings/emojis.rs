//! Settings → Emojis & Stickers: the user's own pack and the packs that work
//! in every room.

use diddy_core::StickerPack;
use diddy_core::room_pack::{GlobalPack, RoomPacks};
use diddy_core::stickers::PackUsage;
use diddy_core::user_pack::{PackImage, suggest_shortcode};
use gpui::Focusable as _;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, ImageSource, PathPromptOptions, SharedString, Window, div, px,
};

use super::SettingsView;
use super::kit::{
    self, Tone, button, card, disabled_button, error_line, hint, row, row_between, section,
};
use crate::components::{InputEvent, TextInput, icon};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::img;

/// Size of a picture in the pack editor, in logical pixels.
const PICTURE: f32 = 32.;

#[derive(Default)]
pub struct EmojisState {
    /// `None` while loading.
    packs: Option<Result<Vec<StickerPack>, SharedString>>,
    favorites: Option<Result<Vec<GlobalPack>, SharedString>>,
    search: Option<Entity<TextInput>>,
    browsed: Option<(String, RoomPacks)>,
    usage: PackUsage,
    error: Option<SharedString>,
    /// The user's pack is open for editing ("View").
    editing: bool,
    /// The pictures of the user's pack as the server has them; `None` while
    /// loading.
    images: Option<Result<Vec<PackImage>, SharedString>>,
    /// An upload or removal is running.
    busy: bool,
    /// The image whose "Remove" was clicked once.
    confirm_remove: Option<String>,
}

impl EmojisState {
    pub(super) fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn refresh(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        self.favorites = None;
        let request = state.read(cx).core().global_pack_rooms();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.emojis.favorites = Some(result.map_err(|e| format!("{e:#}").into()));
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.packs = None;
        self.error = None;
        self.confirm_remove = None;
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
            prompt: Some(diddy_i18n::t!("Choose picture").into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.emojis.error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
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
                let request = this.state.read(cx).core().add_user_pack_image(
                    shortcode,
                    path,
                    this.emojis.usage,
                );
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
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The pictures of the user's pack with Upload and Remove.
    fn pack_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.emojis.busy;
        let upload = if busy {
            disabled_button(cx, "pack-upload", diddy_i18n::t!("Upload"), Tone::Primary)
        } else {
            button(
                cx,
                "pack-upload",
                diddy_i18n::t!("Upload"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.add_pack_image(cx)),
            )
        };
        let mut rows = vec![row(
            cx,
            diddy_i18n::t!("Add Emoji"),
            Some(
                diddy_i18n::t!("PNG, JPG, GIF or WebP. The file name becomes its shortcode.")
                    .into(),
            ),
            Some(upload.into_any_element()),
        )];
        let on_usage = Self::index_handler(cx, |this, index, cx| {
            this.emojis.usage = PackUsage::ALL[index];
            cx.notify();
        });
        let usage = kit::segmented(
            cx,
            "personal-pack-usage",
            &PackUsage::LABELS.map(diddy_i18n::text),
            self.emojis.usage.index(),
            on_usage,
        );
        rows.push(row(
            cx,
            diddy_i18n::t!("Use new images as"),
            None,
            Some(usage),
        ));
        match &self.emojis.images {
            None => rows.push(hint(cx, diddy_i18n::t!("Loading…"))),
            Some(Err(_)) => {}
            Some(Ok(images)) if images.is_empty() => {
                rows.push(hint(cx, diddy_i18n::t!("No emojis yet.")));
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
                    let armed = self.emojis.confirm_remove.as_ref() == Some(&image.shortcode);
                    let (label, tone) = if armed {
                        (diddy_i18n::t!("Really remove?"), Tone::Critical)
                    } else {
                        (diddy_i18n::t!("Remove"), Tone::CriticalSoft)
                    };
                    let remove = if busy {
                        disabled_button(cx, ("pack-remove", index), label, tone)
                    } else {
                        let shortcode = image.shortcode.clone();
                        button(
                            cx,
                            ("pack-remove", index),
                            label,
                            tone,
                            cx.listener(move |this, _, _, cx| {
                                // The first click asks, the second removes.
                                if this.emojis.confirm_remove.as_ref() != Some(&shortcode) {
                                    this.emojis.confirm_remove = Some(shortcode.clone());
                                    cx.notify();
                                    return;
                                }
                                this.emojis.confirm_remove = None;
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
                        Some(diddy_i18n::text(PackUsage::LABELS[image.usage.index()]).into()),
                        Some(remove.into_any_element()),
                    ));
                }
            }
        }
        card(cx, rows)
    }

    fn browse_pack_room(&mut self, room_id: String, cx: &mut Context<Self>) {
        if self.emojis.busy {
            return;
        }
        self.emojis.busy = true;
        self.emojis.error = None;
        self.emojis.browsed = None;
        let request = self.state.read(cx).core().room_packs(room_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.emojis.busy = false;
                match result {
                    Ok(packs) => this.emojis.browsed = Some((room_id, packs)),
                    Err(err) => this.emojis.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn favorite_rows(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(favorites) = &self.emojis.favorites else {
            return vec![hint(cx, diddy_i18n::t!("Loading favorite packs…"))];
        };
        let favorites = match favorites {
            Ok(packs) => packs,
            Err(err) => return vec![error_line(cx, err.clone()).into_any_element()],
        };
        let browse = button(
            cx,
            "pack-browse",
            if self.emojis.search.is_some() {
                diddy_i18n::t!("Close")
            } else {
                diddy_i18n::t!("Browse")
            },
            Tone::Secondary,
            cx.listener(|this, _, window, cx| {
                this.emojis.browsed = None;
                if this.emojis.search.take().is_none() {
                    let input = cx.new(|cx| {
                        TextInput::new(window, cx)
                            .kind(FieldKind::Search)
                            .placeholder(diddy_i18n::t!("Search rooms and spaces"))
                            .text_size(13.)
                    });
                    cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.emojis.browsed = None;
                            cx.notify();
                        }
                    })
                    .detach();
                    input.focus_handle(cx).focus(window, cx);
                    this.emojis.search = Some(input);
                }
                cx.notify();
            }),
        );
        let mut rows = vec![row(
            cx,
            diddy_i18n::t!("Select Pack"),
            Some(diddy_i18n::t!("Choose packs from rooms and spaces to use everywhere.").into()),
            Some(browse.into_any_element()),
        )];
        if let Some(input) = &self.emojis.search {
            rows.push(kit::padded(input.clone()));
            if self.emojis.busy {
                rows.push(hint(cx, diddy_i18n::t!("Loading…")));
            } else if let Some((id, room)) = &self.emojis.browsed {
                let back = button(
                    cx,
                    "pack-back",
                    diddy_i18n::t!("Back"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| {
                        this.emojis.browsed = None;
                        cx.notify();
                    }),
                );
                rows.push(row(cx, id.clone(), None, Some(back.into_any_element())));
                if room.packs.is_empty() {
                    rows.push(hint(cx, diddy_i18n::t!("No packs here.")));
                }
                for (index, pack) in room.packs.iter().enumerate() {
                    let chosen = favorites
                        .iter()
                        .any(|entry| entry.room_id == *id && entry.state_key == pack.key);
                    let room_id = id.clone();
                    let key = pack.key.clone();
                    let add = if chosen {
                        disabled_button(
                            cx,
                            ("pack-add", index),
                            diddy_i18n::t!("Added"),
                            Tone::Secondary,
                        )
                    } else {
                        button(
                            cx,
                            ("pack-add", index),
                            diddy_i18n::t!("Add"),
                            Tone::Primary,
                            cx.listener(move |this, _, _, cx| {
                                let request = this.state.read(cx).core().set_global_pack(
                                    room_id.clone(),
                                    key.clone(),
                                    true,
                                );
                                this.run_pack_edit(request, cx);
                            }),
                        )
                    };
                    rows.push(row(
                        cx,
                        pack.name.clone(),
                        Some(
                            diddy_i18n::tn!(
                                "{{count}} image",
                                "{{count}} images",
                                pack.images.len()
                            )
                            .into(),
                        ),
                        Some(add.into_any_element()),
                    ));
                }
            } else {
                let state = self.state.read(cx);
                let choices = matching_rooms(
                    state
                        .rooms
                        .iter()
                        .map(|r| (r.title(), r.id.as_str()))
                        .chain(
                            state
                                .spaces
                                .iter()
                                .map(|s| (s.name.as_str(), s.id.as_str())),
                        ),
                    input.read(cx).value(),
                );
                if choices.is_empty() {
                    rows.push(hint(cx, diddy_i18n::t!("No matching rooms.")));
                }
                for (index, (name, id)) in choices.into_iter().enumerate() {
                    let room_id = id.clone();
                    let view = button(
                        cx,
                        ("pack-choose", index),
                        diddy_i18n::t!("View"),
                        Tone::Secondary,
                        cx.listener(move |this, _, _, cx| {
                            this.browse_pack_room(room_id.clone(), cx)
                        }),
                    );
                    rows.push(row(
                        cx,
                        name,
                        Some(id.into()),
                        Some(view.into_any_element()),
                    ));
                }
            }
        }
        for (index, pack) in favorites.iter().enumerate() {
            let id = pack.room_id.clone();
            let key = pack.state_key.clone();
            let remove = if self.emojis.busy {
                disabled_button(
                    cx,
                    ("pack-unfavorite", index),
                    diddy_i18n::t!("Remove"),
                    Tone::Quiet,
                )
            } else {
                button(
                    cx,
                    ("pack-unfavorite", index),
                    diddy_i18n::t!("Remove"),
                    Tone::Quiet,
                    cx.listener(move |this, _, _, cx| {
                        let request = this.state.read(cx).core().set_global_pack(
                            id.clone(),
                            key.clone(),
                            false,
                        );
                        this.run_pack_edit(request, cx);
                    }),
                )
            };
            rows.push(row(
                cx,
                pack.name.clone(),
                Some(pack.room_id.clone().into()),
                Some(remove.into_any_element()),
            ));
        }
        rows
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

        let pack_name = default_pack_name(user_pack);
        let view = button(
            cx,
            "view-user-pack",
            if self.emojis.editing {
                diddy_i18n::t!("Hide")
            } else {
                diddy_i18n::t!("View")
            },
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
        let sticker = icon(Icon::Sticker, px(24.)).filled(true);
        let mut default_cards = vec![card(
            cx,
            vec![row_between(
                cx,
                Some(sticker.into_any_element()),
                pack_name,
                Some(diddy_i18n::t!("Your own emojis and stickers, for every room.").into()),
                Some(view.into_any_element()),
            )],
        )];
        if self.emojis.editing {
            default_cards.push(self.pack_editor(cx));
        }
        let default_pack = section(diddy_i18n::t!("Default Pack"), default_cards);

        let favorites = self.favorite_rows(window, cx);
        let mut sections = vec![
            default_pack,
            section(diddy_i18n::t!("Favorite Packs"), vec![card(cx, favorites)]),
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
        .map(|pack| pack.label().trim())
        .unwrap_or_else(|| diddy_i18n::t!("Personal Pack"))
        .to_owned()
}

/// Keep the initial list short. Searching by ID disambiguates rooms
/// with the same display name.
fn matching_rooms<'a>(
    rooms: impl Iterator<Item = (&'a str, &'a str)>,
    query: &str,
) -> Vec<(String, String)> {
    let query = query.trim().to_lowercase();
    rooms
        .filter(|(name, id)| {
            name.to_lowercase().contains(&query) || id.to_lowercase().contains(&query)
        })
        .take(10)
        .map(|(name, id)| (name.to_owned(), id.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_match_rooms_by_display_name_or_id_before_limiting_results() {
        let rooms = [("Cats", "!abc:s"), ("Cats", "!def:s"), ("Dogs", "!g:s")];
        assert_eq!(matching_rooms(rooms.into_iter(), " CAT ").len(), 2);
        assert_eq!(matching_rooms(rooms.into_iter(), "DEF")[0].1, "!def:s");
        assert_eq!(matching_rooms(rooms.into_iter().cycle(), "").len(), 10);
    }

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
