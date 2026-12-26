//! Room and space image packs. Management is permission gated, browsing
//! remains available to everybody in the room.

use std::path::PathBuf;

use diddy_core::RoomSettings;
use diddy_core::room_pack::{PackChange, RoomPack, RoomPacks};
use diddy_core::stickers::PackUsage;
use diddy_core::user_pack::PackImage;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Window, div, px};

use super::RoomSettingsDialog;
use crate::components::{EmptyState, TextInput, h_flex, icon};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::theme::{ActiveTheme as _, img};
use crate::views::settings::kit::{
    self, Tone, button, card, hint, row, row_between, row_with, section,
};

pub(super) struct PacksState {
    loaded: Option<RoomPacks>,
    busy: bool,
    name: Entity<TextInput>,
    /// The new name of the pack that is open.
    rename: Entity<TextInput>,
    /// Who made the images of the pack that is open.
    attribution: Entity<TextInput>,
    shortcode: Entity<TextInput>,
    selected: Option<String>,
    editing: Option<String>,
    usage: PackUsage,
    /// The image whose "Remove" was clicked once: its pack and shortcode.
    confirm_remove: Option<(String, String)>,
    /// The pack whose "Delete" was clicked once.
    confirm_delete: Option<String>,
}

impl PacksState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<RoomSettingsDialog>) -> Self {
        Self {
            loaded: None,
            busy: false,
            name: cx.new(|cx| {
                TextInput::new(window, cx)
                    .kind(FieldKind::Name)
                    .placeholder(diddy_i18n::t!("Pack name"))
                    .text_size(13.)
            }),
            rename: cx.new(|cx| {
                TextInput::new(window, cx)
                    .kind(FieldKind::Name)
                    .placeholder(diddy_i18n::t!("Pack name"))
                    .text_size(13.)
            }),
            attribution: cx.new(|cx| {
                TextInput::new(window, cx)
                    .kind(FieldKind::Prose)
                    .text_size(13.)
            }),
            shortcode: cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder(diddy_i18n::t!("Shortcode"))
                    .text_size(13.)
            }),
            selected: None,
            editing: None,
            usage: PackUsage::Both,
            confirm_remove: None,
            confirm_delete: None,
        }
    }
}

/// An image before a row, or its place while it loads. A pack without any
/// has the icon of stickers there.
fn picture(mxc_uri: Option<&str>, cx: &mut Context<RoomSettingsDialog>) -> AnyElement {
    let view = cx.entity_id();
    let image = mxc_uri.and_then(|uri| crate::images::emoticon(uri, 32, Some(view), cx));
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.))
        .children(image.map(|image| img(image).size(px(32.))))
        .when(mxc_uri.is_none(), |el| {
            el.child(icon(Icon::Sticker, px(20.)).color(cx.theme().muted_foreground))
        })
        .into_any_element()
}

impl RoomSettingsDialog {
    pub(super) fn open_packs_page(&mut self, cx: &mut Context<Self>) {
        if self.packs.busy {
            return;
        }
        self.packs.busy = true;
        self.packs.confirm_remove = None;
        self.packs.confirm_delete = None;
        self.error = None;
        let request = self.state.read(cx).core().room_packs(self.room_id.clone());
        cx.spawn(async move |this, cx| {
            let response = request.await;
            this.update(cx, |this, cx| {
                this.packs.busy = false;
                match response {
                    Ok(packs) => this.packs.loaded = Some(packs),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn change_pack(&mut self, key: String, change: PackChange, cx: &mut Context<Self>) {
        if self.packs.busy {
            return;
        }
        let creating = matches!(change, PackChange::Create);
        let request =
            self.state
                .read(cx)
                .core()
                .change_room_pack(self.room_id.clone(), key.clone(), change);
        self.packs.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.packs.busy = false;
                match result {
                    Ok(()) => {
                        if creating {
                            this.packs.selected = Some(key);
                        }
                        this.packs.editing = None;
                        this.open_packs_page(cx);
                    }
                    Err(err) => {
                        // Some of several pictures may have made it. The reload
                        // clears the error.
                        this.open_packs_page(cx);
                        this.error = Some(format!("{err:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks for pictures, `several` or one, and changes the pack with them.
    fn upload_to_pack(
        &mut self,
        key: String,
        several: bool,
        change: fn(Vec<PathBuf>) -> PackChange,
        cx: &mut Context<Self>,
    ) {
        let picked = crate::choose_pictures(several, cx);
        cx.spawn(async move |this, cx| {
            let Ok(result) = picked.await else { return };
            this.update(cx, |this, cx| {
                let paths = match result {
                    Ok(paths) => paths,
                    Err(err) => {
                        this.error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
                        cx.notify();
                        return;
                    }
                };
                let paths = paths.unwrap_or_default();
                if !paths.is_empty() {
                    this.change_pack(key, change(paths), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn packs_page(
        &mut self,
        settings: &RoomSettings,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(list) = &self.packs.loaded else {
            return vec![hint(
                cx,
                if self.packs.busy {
                    diddy_i18n::t!("Loading packs…")
                } else {
                    diddy_i18n::t!("Reopen this page to try again.")
                },
            )];
        };
        let mut sections = Vec::new();
        if self.packs.busy {
            sections.push(hint(cx, diddy_i18n::t!("Updating packs…")));
        } else if list.can_edit {
            let create = button(
                cx,
                "pack-create",
                diddy_i18n::t!("Create Pack"),
                Tone::Primary,
                cx.listener(|this, _, window, cx| {
                    let key = this.packs.name.read(cx).value().trim().to_owned();
                    this.packs
                        .name
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    // The new pack opens as soon as it exists, with its name to change.
                    this.packs.selected = None;
                    this.packs
                        .rename
                        .update(cx, |input, cx| input.set_value(key.clone(), window, cx));
                    this.packs
                        .attribution
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.change_pack(key, PackChange::Create, cx);
                }),
            );
            sections.push(card(
                cx,
                vec![
                    h_flex()
                        .p(px(12.))
                        .gap(px(12.))
                        .child(div().min_w_0().flex_1().child(self.packs.name.clone()))
                        .child(create)
                        .into_any_element(),
                ],
            ));
        } else {
            sections.push(hint(
                cx,
                diddy_i18n::t!("You need permission to manage emojis and stickers."),
            ));
        }
        let mut rows = Vec::new();
        for (index, pack) in list.packs.iter().enumerate() {
            let key = pack.key.clone();
            let name = pack.name.clone();
            let attribution = pack.attribution.clone();
            let open = self.packs.selected.as_ref() == Some(&key);
            let view = button(
                cx,
                ("room-pack", index),
                if open {
                    diddy_i18n::t!("Hide")
                } else {
                    diddy_i18n::t!("View")
                },
                Tone::Secondary,
                cx.listener(move |this, _, window, cx| {
                    this.packs.selected = (!open).then(|| key.clone());
                    this.packs.editing = None;
                    this.packs.confirm_delete = None;
                    this.packs
                        .rename
                        .update(cx, |input, cx| input.set_value(name.clone(), window, cx));
                    this.packs.attribution.update(cx, |input, cx| {
                        input.set_value(attribution.clone(), window, cx)
                    });
                    cx.notify();
                }),
            );
            let picture = picture(pack.picture(), cx);
            rows.push(row_between(
                cx,
                Some(picture),
                pack.name.clone(),
                Some(
                    diddy_i18n::tn!("{{count}} image", "{{count}} images", pack.images.len())
                        .into(),
                ),
                Some(view.into_any_element()),
            ));
            if open {
                rows.extend(self.pack_rows(pack, list.can_edit && !self.packs.busy, cx));
            }
        }
        let title = if settings.is_space {
            diddy_i18n::t!("Space Packs")
        } else {
            diddy_i18n::t!("Room Packs")
        };
        let body = if rows.is_empty() {
            EmptyState::new(Icon::Sticker, diddy_i18n::t!("No packs yet."))
                .compact()
                .into_any_element()
        } else {
            card(cx, rows)
        };
        sections.push(section(title, vec![body]));
        sections
    }

    fn pack_rows(&self, pack: &RoomPack, edit: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        if edit {
            rows.push(self.rename_row(pack, cx));
            rows.push(self.pack_picture_row(pack, cx));
            rows.push(self.attribution_row(pack, cx));
            let key = pack.key.clone();
            let upload = button(
                cx,
                "room-pack-upload",
                diddy_i18n::t!("Upload"),
                Tone::Primary,
                cx.listener(move |this, _, _, cx| {
                    let add = |paths| PackChange::Add {
                        paths,
                        usage: PackUsage::Both,
                    };
                    this.upload_to_pack(key.clone(), true, add, cx);
                }),
            );
            rows.push(row(
                cx,
                diddy_i18n::t!("Add Images"),
                Some(
                    diddy_i18n::t!(
                        "PNG, JPG, GIF or WebP, several at once if you like. Edit their shortcodes and usage below."
                    )
                    .into(),
                ),
                Some(upload.into_any_element()),
            ));
        } else if !pack.attribution.is_empty() {
            rows.push(row(
                cx,
                diddy_i18n::t!("Attribution"),
                Some(pack.attribution.clone().into()),
                None,
            ));
        }
        for (index, image) in pack.images.iter().enumerate() {
            let before = Some(picture(Some(&image.mxc_uri), cx));
            let editing = self.packs.editing.as_ref() == Some(&image.shortcode);
            let controls = edit.then(|| self.image_controls(pack, image, index, editing, cx));
            rows.push(row_between(
                cx,
                before,
                format!(":{}:", image.shortcode),
                Some(diddy_i18n::text(PackUsage::LABELS[image.usage.index()]).into()),
                controls,
            ));
            if editing && edit {
                let view = cx.weak_entity();
                let usage = kit::segmented(
                    cx,
                    "room-pack-usage",
                    &PackUsage::LABELS.map(diddy_i18n::text),
                    self.packs.usage.index(),
                    move |index, _, cx| {
                        view.update(cx, |this, cx| {
                            this.packs.usage = PackUsage::ALL[index];
                            cx.notify();
                        })
                        .ok();
                    },
                );
                let key = pack.key.clone();
                let old = image.shortcode.clone();
                let save = button(
                    cx,
                    "room-pack-save",
                    diddy_i18n::t!("Save"),
                    Tone::Primary,
                    cx.listener(move |this, _, _, cx| {
                        let shortcode = this.packs.shortcode.read(cx).value().trim().to_owned();
                        this.change_pack(
                            key.clone(),
                            PackChange::Edit {
                                old: old.clone(),
                                shortcode,
                                usage: this.packs.usage,
                            },
                            cx,
                        );
                    }),
                );
                rows.push(
                    h_flex()
                        .gap(px(8.))
                        .p(px(12.))
                        .child(div().min_w_0().flex_1().child(self.packs.shortcode.clone()))
                        .child(usage)
                        .child(save)
                        .into_any_element(),
                );
            }
        }
        if edit {
            rows.push(self.delete_row(pack, cx));
        }
        rows
    }

    fn rename_row(&self, pack: &RoomPack, cx: &mut Context<Self>) -> AnyElement {
        let key = pack.key.clone();
        let rename = button(
            cx,
            "room-pack-rename",
            diddy_i18n::t!("Rename"),
            Tone::Secondary,
            cx.listener(move |this, _, _, cx| {
                let name = this.packs.rename.read(cx).value().to_string();
                this.change_pack(key.clone(), PackChange::Rename(name), cx);
            }),
        );
        h_flex()
            .gap(px(8.))
            .p(px(12.))
            .child(div().min_w_0().flex_1().child(self.packs.rename.clone()))
            .child(rename)
            .into_any_element()
    }

    fn pack_picture_row(&self, pack: &RoomPack, cx: &mut Context<Self>) -> AnyElement {
        let key = pack.key.clone();
        let upload = button(
            cx,
            "room-pack-picture",
            diddy_i18n::t!("Upload"),
            Tone::Secondary,
            cx.listener(move |this, _, _, cx| {
                let set = |paths: Vec<PathBuf>| PackChange::Picture(paths.into_iter().next());
                this.upload_to_pack(key.clone(), false, set, cx);
            }),
        );
        let remove = pack.avatar_url.is_some().then(|| {
            let key = pack.key.clone();
            button(
                cx,
                "room-pack-picture-remove",
                diddy_i18n::t!("Remove"),
                Tone::CriticalSoft,
                cx.listener(move |this, _, _, cx| {
                    this.change_pack(key.clone(), PackChange::Picture(None), cx);
                }),
            )
        });
        row(
            cx,
            diddy_i18n::t!("Picture"),
            Some(
                diddy_i18n::t!(
                    "Stands for the pack where emojis and stickers are picked. Without one, its first image does."
                )
                .into(),
            ),
            Some(
                h_flex()
                    .gap(px(8.))
                    .children(remove)
                    .child(upload)
                    .into_any_element(),
            ),
        )
    }

    fn attribution_row(&self, pack: &RoomPack, cx: &mut Context<Self>) -> AnyElement {
        let key = pack.key.clone();
        let save = button(
            cx,
            "room-pack-attribution",
            diddy_i18n::t!("Save"),
            Tone::Secondary,
            cx.listener(move |this, _, _, cx| {
                let text = this.packs.attribution.read(cx).value().to_string();
                this.change_pack(key.clone(), PackChange::Attribution(text), cx);
            }),
        );
        row_with(
            cx,
            diddy_i18n::t!("Attribution"),
            Some(diddy_i18n::t!("Who made the images, or where they are from.").into()),
            Some(save.into_any_element()),
            self.packs.attribution.clone().into_any_element(),
        )
    }

    fn delete_row(&self, pack: &RoomPack, cx: &mut Context<Self>) -> AnyElement {
        let key = pack.key.clone();
        let (label, tone) = if self.packs.confirm_delete.as_ref() == Some(&key) {
            (diddy_i18n::t!("Really delete?"), Tone::Critical)
        } else {
            (diddy_i18n::t!("Delete"), Tone::CriticalSoft)
        };
        let delete = button(
            cx,
            "room-pack-delete",
            label,
            tone,
            cx.listener(move |this, _, _, cx| {
                // The first click asks, the second deletes.
                if this.packs.confirm_delete.as_ref() != Some(&key) {
                    this.packs.confirm_delete = Some(key.clone());
                    cx.notify();
                    return;
                }
                this.packs.confirm_delete = None;
                this.change_pack(key.clone(), PackChange::Delete, cx);
            }),
        );
        row(
            cx,
            diddy_i18n::t!("Delete Pack"),
            Some(diddy_i18n::t!("Nobody can pick its images any more.").into()),
            Some(delete.into_any_element()),
        )
    }

    fn image_controls(
        &self,
        pack: &RoomPack,
        image: &PackImage,
        index: usize,
        editing: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let code = image.shortcode.clone();
        let usage = image.usage;
        let edit = button(
            cx,
            ("room-pack-edit", index),
            if editing {
                diddy_i18n::t!("Cancel")
            } else {
                diddy_i18n::t!("Edit")
            },
            Tone::Secondary,
            cx.listener(move |this, _, window, cx| {
                this.packs.editing = (!editing).then(|| code.clone());
                this.packs.usage = usage;
                this.packs
                    .shortcode
                    .update(cx, |input, cx| input.set_value(code.clone(), window, cx));
                cx.notify();
            }),
        );
        let asked = (pack.key.clone(), image.shortcode.clone());
        let armed = self.packs.confirm_remove.as_ref() == Some(&asked);
        let (label, tone) = if armed {
            (diddy_i18n::t!("Really remove?"), Tone::Critical)
        } else {
            (diddy_i18n::t!("Remove"), Tone::CriticalSoft)
        };
        let remove = button(
            cx,
            ("room-pack-remove", index),
            label,
            tone,
            cx.listener(move |this, _, _, cx| {
                // The first click asks, the second removes.
                if this.packs.confirm_remove.as_ref() != Some(&asked) {
                    this.packs.confirm_remove = Some(asked.clone());
                    cx.notify();
                    return;
                }
                this.packs.confirm_remove = None;
                let (key, code) = asked.clone();
                this.change_pack(key, PackChange::Remove(code), cx);
            }),
        );
        h_flex()
            .gap(px(8.))
            .child(edit)
            .child(remove)
            .into_any_element()
    }
}
