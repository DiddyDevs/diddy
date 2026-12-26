//! Settings → Emojis & Stickers: the user's own pack and the packs that work
//! in every room.

use diddy_core::StickerPack;
use diddy_core::room_pack::{GlobalPack, RoomPacks};
use diddy_core::stickers::PackUsage;
use diddy_core::user_pack::PackImage;
use gpui::Focusable as _;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, ImageSource, SharedString, Task, Window, div, px};

use super::SettingsView;
use super::cells::{self, Cell, Cells, End};
use super::kit::{
    self, Tone, button, card, disabled_button, error_line, hint, row, row_between, section,
};
use super::layout::Screen;
use super::phone::Ask;
use crate::components::{InputEvent, TextInput, h_flex, icon};
use crate::icons::Icon;
use crate::name_search::folded;
use crate::native::{FieldKind, Haptic, haptic};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, img};

/// Size of a picture in the pack editor, in logical pixels.
const PICTURE: f32 = 32.;

#[derive(Default)]
pub struct EmojisState {
    /// `None` while loading.
    packs: Option<Result<Vec<StickerPack>, SharedString>>,
    favorites: Option<Result<Vec<GlobalPack>, SharedString>>,
    /// Reads them; a newer read takes the place of an older one.
    favorites_read: Option<Task<()>>,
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
    edit: Option<ImageEdit>,
}

/// The picture of the user's pack that is being edited.
struct ImageEdit {
    /// As the pack has it.
    image: PackImage,
    shortcode: Entity<TextInput>,
    /// Chosen, on a desktop not saved yet.
    usage: PackUsage,
}

impl EmojisState {
    pub(super) fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn refresh(&mut self, state: &Entity<AppState>, cx: &mut Context<SettingsView>) {
        self.favorites = None;
        self.load_favorites(state, cx);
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

    /// Reads the favourite packs. Those on screen stay until the answer comes.
    pub(super) fn load_favorites(
        &mut self,
        state: &Entity<AppState>,
        cx: &mut Context<SettingsView>,
    ) {
        let request = state.read(cx).core().global_pack_rooms();
        self.favorites_read = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.emojis.favorites = Some(result.map_err(|e| format!("{e:#}").into()));
                cx.notify();
            })
            .ok();
        }));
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
    /// "Upload": picks pictures and adds them under shortcodes from their names.
    fn add_pack_images(&mut self, cx: &mut Context<Self>) {
        let picked = crate::choose_pictures(true, cx);
        cx.spawn(async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(paths)) => paths.unwrap_or_default(),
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
                Err(_) => Vec::new(),
            };
            if paths.is_empty() {
                return;
            }
            this.update(cx, |this, cx| {
                let core = this.state.read(cx).core();
                let request = core.add_user_pack_images(paths, this.emojis.usage);
                this.run_pack_edit(request, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Runs an upload or removal, then reloads the pack.
    fn run_pack_edit(&mut self, request: diddy_core::CoreFuture<()>, cx: &mut Context<Self>) {
        self.run_pack_edit_then(request, |_| {}, cx);
    }

    /// The same, with `done` once the server has the change.
    fn run_pack_edit_then(
        &mut self,
        request: diddy_core::CoreFuture<()>,
        done: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.emojis.busy = true;
        self.emojis.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.emojis.busy = false;
                if result.is_ok() {
                    done(this);
                }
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

    fn start_image_edit(&mut self, image: PackImage, window: &mut Window, cx: &mut Context<Self>) {
        let phone = crate::state::on_phone(cx);
        let shortcode = cx.new(|cx| {
            let input = TextInput::new(window, cx).placeholder(diddy_i18n::t!("Shortcode"));
            if phone {
                cells::sized(input, cx)
            } else {
                input.text_size(kit::field_size(cx))
            }
        });
        shortcode.update(cx, |input, cx| {
            input.set_value(image.shortcode.clone(), window, cx)
        });
        cx.subscribe(&shortcode, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_image_edit(cx);
            }
        })
        .detach();
        self.emojis.confirm_remove = None;
        self.emojis.error = None;
        self.emojis.edit = Some(ImageEdit {
            usage: image.usage,
            image,
            shortcode,
        });
        cx.notify();
    }

    /// Saves the picture as it is typed and chosen. A desktop closes the editor then, the page
    /// of a phone goes on with the picture as it is now.
    fn save_image_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.emojis.edit.as_ref().filter(|_| !self.emojis.busy) else {
            return;
        };
        let old = edit.image.shortcode.clone();
        let changed = PackImage {
            shortcode: edit.shortcode.read(cx).value().trim().to_owned(),
            usage: edit.usage,
            ..edit.image.clone()
        };
        let phone = crate::state::on_phone(cx);
        let request = self.state.read(cx).core().edit_user_pack_image(
            old.clone(),
            changed.shortcode.clone(),
            changed.usage,
        );
        let done = move |this: &mut Self| match &mut this.emojis.edit {
            // Another one may be open by now.
            Some(edit) if edit.image.shortcode == old && phone => edit.image = changed,
            Some(edit) if edit.image.shortcode == old => this.emojis.edit = None,
            _ => {}
        };
        self.run_pack_edit_then(request, done, cx);
    }

    /// The row under a picture that is being edited.
    fn image_edit_row(&self, edit: &ImageEdit, cx: &mut Context<Self>) -> AnyElement {
        let on_usage = Self::index_handler(cx, |this, index, cx| {
            if let Some(edit) = &mut this.emojis.edit {
                edit.usage = PackUsage::ALL[index];
            }
            cx.notify();
        });
        let usage = kit::segmented(
            cx,
            "pack-image-usage",
            &PackUsage::LABELS.map(diddy_i18n::text),
            edit.usage.index(),
            on_usage,
        );
        let save = if self.emojis.busy {
            disabled_button(cx, "pack-image-save", diddy_i18n::t!("Save"), Tone::Primary)
        } else {
            button(
                cx,
                "pack-image-save",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_image_edit(cx)),
            )
        };
        h_flex()
            .gap(px(8.))
            .p(px(12.))
            .child(div().min_w_0().flex_1().child(edit.shortcode.clone()))
            .child(usage)
            .child(save)
            .into_any_element()
    }

    /// The pictures of the user's pack with Upload, Edit and Remove.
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
                cx.listener(|this, _, _, cx| this.add_pack_images(cx)),
            )
        };
        let mut rows = vec![row(
            cx,
            diddy_i18n::t!("Add Emojis"),
            Some(
                diddy_i18n::t!("PNG, JPG, GIF or WebP, several at once if you like. The file name becomes the shortcode.")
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
            None => rows.push(kit::padded(hint(cx, diddy_i18n::t!("Loading…")))),
            Some(Err(_)) => {}
            Some(Ok(images)) if images.is_empty() => {
                rows.push(kit::padded(hint(cx, diddy_i18n::t!("No emojis yet."))));
            }
            Some(Ok(images)) => {
                for (index, image) in images.clone().into_iter().enumerate() {
                    let picture = crate::images::emoticon(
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
                    let open = self.emojis.edit.as_ref();
                    let open = open.filter(|edit| edit.image.shortcode == image.shortcode);
                    let label = if open.is_some() {
                        diddy_i18n::t!("Cancel")
                    } else {
                        diddy_i18n::t!("Edit")
                    };
                    let edit = if busy {
                        disabled_button(cx, ("pack-edit", index), label, Tone::Secondary)
                    } else {
                        let (image, open) = (image.clone(), open.is_some());
                        button(
                            cx,
                            ("pack-edit", index),
                            label,
                            Tone::Secondary,
                            cx.listener(move |this, _, window, cx| {
                                if open {
                                    this.leave_pack_image();
                                    cx.notify();
                                } else {
                                    this.start_image_edit(image.clone(), window, cx);
                                }
                            }),
                        )
                    };
                    let controls = h_flex().gap(px(8.)).child(edit).child(remove);
                    rows.push(row_between(
                        cx,
                        Some(before),
                        format!(":{}:", image.shortcode),
                        Some(diddy_i18n::text(PackUsage::LABELS[image.usage.index()]).into()),
                        Some(controls.into_any_element()),
                    ));
                    rows.extend(open.map(|edit| self.image_edit_row(edit, cx)));
                }
            }
        }
        card(cx, rows)
    }

    pub(super) fn browse_pack_room(&mut self, room_id: String, cx: &mut Context<Self>) {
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
                            .text_size(kit::field_size(cx))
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
                this.leave_pack_image();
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

/// The packs on a phone: the lists, the own pack, and the search for more.
impl SettingsView {
    pub(super) fn packs_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let packs = match &self.emojis.packs {
            Some(Ok(packs)) => &packs[..],
            _ => &[],
        };
        let own = packs.iter().find(|pack| pack.room_id.is_none());
        let own = Cells::titled(diddy_i18n::t!("Default Pack"))
            .cell(
                Cell::new("own-pack", default_pack_name(own))
                    .end(End::Chevron)
                    .on_press(
                        cx.listener(|this, _, window, cx| this.push(Screen::OwnPack, window, cx)),
                    ),
            )
            .note(diddy_i18n::t!(
                "Your own emojis and stickers, for every room."
            ));
        let mut favorites = Cells::titled(diddy_i18n::t!("Favorite Packs"));
        match &self.emojis.favorites {
            None => {
                favorites = favorites.cell(
                    Cell::new("packs-loading", diddy_i18n::t!("Loading favorite packs…"))
                        .end(End::Busy),
                )
            }
            Some(Err(error)) => favorites = favorites.error(Some(error.clone())),
            Some(Ok(packs)) => {
                let rows = packs.iter().enumerate().map(|(index, pack)| {
                    let (id, key) = (pack.room_id.clone(), pack.state_key.clone());
                    let remove = cells::word(
                        ("pack-unfavorite", index),
                        diddy_i18n::t!("Remove"),
                        !self.emojis.busy,
                        &theme,
                        cx.listener(move |this, _, _, cx| {
                            let core = this.state.read(cx).core();
                            let request = core.set_global_pack(id.clone(), key.clone(), false);
                            this.run_pack_edit(request, cx);
                        }),
                    );
                    Cell::new(("favorite-pack", index), pack.name.clone())
                        .detail(Some(self.room_name(&pack.room_id, cx)))
                        .end(End::Own(remove))
                });
                favorites = favorites.cells(rows.collect::<Vec<_>>());
            }
        }
        let find = Cell::new("packs-find", diddy_i18n::t!("Select Pack"))
            .color(theme.primary)
            .on_press(cx.listener(|this, _, window, cx| this.push(Screen::FindPacks, window, cx)));
        let favorites = favorites
            .cell(find)
            .note(diddy_i18n::t!(
                "Choose packs from rooms and spaces to use everywhere."
            ))
            .error(self.pack_error());
        vec![own, favorites]
    }

    fn pack_error(&self) -> Option<SharedString> {
        let listing = match &self.emojis.packs {
            Some(Err(error)) => Some(error.clone()),
            _ => None,
        };
        self.emojis.error.clone().or(listing)
    }

    /// A room or space by its name, else by its ID.
    fn room_name(&self, id: &str, cx: &gpui::App) -> SharedString {
        let state = self.state.read(cx);
        let room = state.rooms.iter().find(|room| room.id == id);
        let space = state.spaces.iter().find(|space| space.id == id);
        room.map(|room| room.title().to_owned())
            .or_else(|| space.map(|space| space.name.clone()))
            .unwrap_or_else(|| id.to_owned())
            .into()
    }

    /// The own pack is opened: what is in it, from the server.
    pub(super) fn enter_own_pack(&mut self, cx: &mut Context<Self>) {
        self.emojis.editing = true;
        self.emojis.images = None;
        let state = self.state.clone();
        self.emojis.load_images(&state, cx);
    }

    pub(super) fn own_pack_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let add = Cell::new("pack-upload", diddy_i18n::t!("Add Emojis"));
        let add = if self.emojis.busy {
            add.end(End::Busy)
        } else {
            add.color(theme.primary)
                .on_press(cx.listener(|this, _, _, cx| this.add_pack_images(cx)))
        };
        let add = Cells::new()
            .cell(add)
            .note(diddy_i18n::t!(
                "PNG, JPG, GIF or WebP, several at once if you like. The file name becomes the shortcode."
            ))
            .error(self.emojis.error.clone());
        let usage = PackUsage::ALL
            .into_iter()
            .enumerate()
            .map(|(index, usage)| {
                Cell::new(
                    ("pack-usage", index),
                    diddy_i18n::text(PackUsage::LABELS[index]),
                )
                .end(End::Check(self.emojis.usage == usage))
                .on_press(cx.listener(move |this, _, _, cx| {
                    haptic(Haptic::Selection, cx);
                    this.emojis.usage = usage;
                    cx.notify();
                }))
            });
        let usage: Vec<_> = usage.collect();
        let usage = Cells::titled(diddy_i18n::t!("Use new images as")).cells(usage);
        let images = Cells::titled(diddy_i18n::t!("Images"));
        let images = match &self.emojis.images {
            None => {
                images.cell(Cell::new("pack-loading", diddy_i18n::t!("Loading…")).end(End::Busy))
            }
            Some(Err(error)) => images.error(Some(error.clone())),
            Some(Ok(all)) if all.is_empty() => {
                images.cell(Cell::new("pack-empty", diddy_i18n::t!("No emojis yet.")))
            }
            Some(Ok(all)) => {
                let all = all.clone();
                let rows = all.into_iter().enumerate();
                images.cells(
                    rows.map(|(index, image)| self.pack_image_cell(index, image, cx))
                        .collect::<Vec<_>>(),
                )
            }
        };
        vec![add, usage, images]
    }

    fn pack_image_cell(&self, index: usize, image: PackImage, cx: &mut Context<Self>) -> Cell {
        let picture =
            crate::images::emoticon(&image.mxc_uri, PICTURE as u32, Some(cx.entity_id()), cx);
        let picture = picture.map(|picture| img(ImageSource::from(picture)).size(px(PICTURE)));
        let name = format!(":{}:", image.shortcode);
        Cell::new(("pack-image", index), name)
            .picture(div().size(px(PICTURE)).children(picture), PICTURE)
            .detail(Some(
                diddy_i18n::text(PackUsage::LABELS[image.usage.index()]).into(),
            ))
            .end(End::Chevron)
            .on_press(cx.listener(move |this, _, window, cx| {
                this.start_image_edit(image.clone(), window, cx);
                this.push(Screen::PackImage, window, cx);
            }))
    }

    pub(super) fn edited_image_name(&self) -> Option<String> {
        let edit = self.emojis.edit.as_ref()?;
        Some(format!(":{}:", edit.image.shortcode))
    }

    pub(super) fn leave_pack_image(&mut self) {
        self.emojis.edit = None;
    }

    pub(super) fn pack_image_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let Some(edit) = &self.emojis.edit else {
            return vec![Cells::new().note(diddy_i18n::t!("The image no longer exists."))];
        };
        let save = cells::word(
            "pack-image-save",
            diddy_i18n::t!("Save"),
            !self.emojis.busy,
            &theme,
            cx.listener(|this, _, _, cx| this.save_image_edit(cx)),
        );
        let name = Cells::titled(diddy_i18n::t!("Shortcode"))
            .cell(cells::field(
                "pack-image-code",
                None,
                edit.shortcode.clone(),
                End::Own(save),
                &theme,
            ))
            .error(self.emojis.error.clone());
        let usage = PackUsage::ALL
            .into_iter()
            .enumerate()
            .map(|(index, usage)| {
                Cell::new(
                    ("pack-image-usage", index),
                    diddy_i18n::text(PackUsage::LABELS[index]),
                )
                .end(End::Check(edit.usage == usage))
                .on_press(cx.listener(move |this, _, _, cx| {
                    if let Some(edit) = &mut this.emojis.edit
                        && !this.emojis.busy
                    {
                        haptic(Haptic::Selection, cx);
                        edit.usage = usage;
                        this.save_image_edit(cx);
                    }
                }))
            });
        let usage: Vec<_> = usage.collect();
        let usage = Cells::titled(diddy_i18n::t!("Use as")).cells(usage);
        let title = format!(":{}:", edit.image.shortcode);
        let code = edit.image.shortcode.clone();
        let remove = Cell::new("pack-image-remove", diddy_i18n::t!("Remove"))
            .color(theme.danger)
            .on_press(cx.listener(move |this, _, _, cx| {
                let code = code.clone();
                this.ask(
                    Ask::new(diddy_i18n::t!("Remove"), move |this, window, cx| {
                        if this.emojis.busy {
                            return;
                        }
                        let core = this.state.read(cx).core();
                        let request = core.remove_user_pack_image(code.clone());
                        this.leave_page(window, cx);
                        this.run_pack_edit(request, cx);
                    })
                    .title(title.clone()),
                    cx,
                )
            }));
        vec![name, usage, Cells::new().cell(remove)]
    }

    /// The search for packs is opened.
    pub(super) fn enter_pack_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.emojis.browsed = None;
        let input = cx.new(|cx| {
            let input = TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Search rooms and spaces"));
            cells::sized(input, cx)
        });
        cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.emojis.search = Some(input);
    }

    pub(super) fn pack_search_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let Some(input) = self.emojis.search.clone() else {
            return Vec::new();
        };
        let state = self.state.read(cx);
        let rooms = state.rooms.iter().map(|r| (r.title(), r.id.as_str()));
        let spaces = state
            .spaces
            .iter()
            .map(|s| (s.name.as_str(), s.id.as_str()));
        let choices = matching_rooms(rooms.chain(spaces), input.read(cx).value());
        let field = Cells::new().cell(cells::field(
            "packs-search",
            None,
            input,
            End::Nothing,
            cx.theme(),
        ));
        let found = if choices.is_empty() {
            Cells::new().note(diddy_i18n::t!("No matching rooms."))
        } else {
            let rows = choices.into_iter().enumerate().map(|(index, (name, id))| {
                Cell::new(("pack-room", index), name)
                    .end(End::Chevron)
                    .on_press(cx.listener(move |this, _, window, cx| {
                        this.push(Screen::RoomPacks(id.clone()), window, cx)
                    }))
            });
            Cells::new().cells(rows.collect::<Vec<_>>())
        };
        vec![field, found]
    }

    pub(super) fn room_packs_cells(&self, id: &str, cx: &mut Context<Self>) -> Cells {
        let theme = cx.theme().clone();
        let cells = Cells::titled(self.room_name(id, cx)).error(self.emojis.error.clone());
        let packs = match &self.emojis.browsed {
            Some((room, packs)) if room == id => &packs.packs,
            _ if self.emojis.busy => {
                return cells
                    .cell(Cell::new("packs-loading", diddy_i18n::t!("Loading…")).end(End::Busy));
            }
            _ => return cells,
        };
        if packs.is_empty() {
            return cells.cell(Cell::new("packs-none", diddy_i18n::t!("No packs here.")));
        }
        let favorites = match &self.emojis.favorites {
            Some(Ok(favorites)) => &favorites[..],
            _ => &[],
        };
        let rows = packs.iter().enumerate().map(|(index, pack)| {
            let chosen = favorites
                .iter()
                .any(|entry| entry.room_id == id && entry.state_key == pack.key);
            let (room_id, key) = (id.to_owned(), pack.key.clone());
            let add = cells::word(
                ("pack-add", index),
                if chosen {
                    diddy_i18n::t!("Added")
                } else {
                    diddy_i18n::t!("Add")
                },
                !chosen && !self.emojis.busy,
                &theme,
                cx.listener(move |this, _, _, cx| {
                    let core = this.state.read(cx).core();
                    let request = core.set_global_pack(room_id.clone(), key.clone(), true);
                    this.run_pack_edit(request, cx);
                }),
            );
            Cell::new(("room-pack", index), pack.name.clone())
                .detail(Some(
                    diddy_i18n::tn!("{{count}} image", "{{count}} images", pack.images.len())
                        .into(),
                ))
                .end(End::Own(add))
        });
        cells.cells(rows.collect::<Vec<_>>())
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
    let query = folded(query.trim());
    rooms
        .filter(|(name, id)| folded(name).contains(&query) || folded(id).contains(&query))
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
