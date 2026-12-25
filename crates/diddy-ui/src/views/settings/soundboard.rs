//! The "Soundboard" section of Settings → Calls & Audio: add, preview,
//! rename, give an emoji, set the volume and the key of, and delete the clips.

use anyhow::Result;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Focusable as _, SharedString, Window, div, px};

use std::collections::HashMap;

use super::SettingsView;
use super::calls::{HotkeyTarget, format_hotkey};
use super::cells::{self, Cell, Cells, End};
use super::kit::{
    self, Tone, button, card, error_line, field, row, row_with, section_with, switch_row,
};
use super::layout::Screen;
use super::phone::Ask;
use super::rows::switch_cell;
use crate::audio::{Audio, CLIP_FORMATS, Clip, ClipId, Soundboard, import_clips};
use crate::components::{IconButton, InputEvent, TextInput, h_flex, icon, v_flex};
use crate::emoji::{EmojiPicker, EmojiPickerEvent};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::settings as prefs;
use crate::soundboard_hotkeys::rivals;
use crate::soundboard_hotkeys_model::{Conflict, bindings, conflict_text, conflicts};
use crate::soundboard_sync;
use crate::theme::ActiveTheme as _;
use crate::views::myinstants::OpenMyInstantsImport;
use diddy_core::soundboard_sync::SyncedSound;

/// Step of the volume buttons, in percent.
const VOLUME_STEP: u8 = 10;

/// What is being changed about one clip.
enum Edit {
    Rename(ClipId, Entity<TextInput>),
    Emoji(ClipId, Entity<EmojiPicker>),
    Delete(ClipId),
}

#[derive(Default)]
pub struct SoundboardState {
    /// `None` while loading.
    clips: Option<Vec<Clip>>,
    busy: bool,
    error: Option<SharedString>,
    edit: Option<Edit>,
    /// "Download synced sounds automatically" is waiting for its warning to be
    /// confirmed.
    confirm_auto_download: bool,
}

impl SoundboardState {
    pub(super) fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn refresh(&mut self, cx: &mut Context<SettingsView>) {
        *self = Self::default();
        load(cx);
    }

    /// Closes a rename, emoji or delete in progress; returns whether there was one.
    pub fn cancel_edit(&mut self) -> bool {
        let pending = self.edit.take().is_some();
        // Escape also leaves the warning without turning anything on.
        std::mem::take(&mut self.confirm_auto_download) || pending
    }
}

/// Reads the library off the UI thread. Clips from before durations were
/// stored get theirs from the file.
pub(super) fn load(cx: &mut Context<SettingsView>) {
    let library = library(cx);
    let list = cx.background_spawn(async move {
        let mut clips = library.list()?;
        for clip in &mut clips {
            clip.duration_ms = library.duration_ms(clip).ok();
        }
        anyhow::Ok(clips)
    });
    cx.spawn(async move |this, cx| {
        let result = list.await;
        let _ = this.update(cx, |this, cx| {
            match result {
                Ok(clips) => this.soundboard.clips = Some(clips),
                Err(error) => {
                    this.soundboard.clips = Some(Vec::new());
                    this.soundboard.error = Some(format!("{error:#}").into());
                }
            }
            cx.notify();
        });
    })
    .detach();
}

fn library(cx: &gpui::App) -> Soundboard {
    cx.global::<Audio>().soundboard.clone()
}

const KEYS_BACKGROUND: &str = diddy_i18n::t_mark!(
    "While you are in a call, the keys play their sounds when Diddy is not in front. Other apps then no longer get these keys."
);
const KEYS_HINT: &str = diddy_i18n::t_mark!(
    "Keys play sounds in calls. In the background they need Ctrl, Alt or Super, or a key such as F13 to F24; on Wayland they work only while a Diddy window has focus."
);

const AUTO_DOWNLOAD_OFF: &str = diddy_i18n::t_mark!(
    "Sounds you or others add to the synced soundboard on another device are listed here as not downloaded. This device downloads one only when you press Download."
);
const AUTO_DOWNLOAD_WARNING: &str = diddy_i18n::t_mark!(
    "With this on, this device connects to MyInstants, an outside service, by itself to download every synced sound it does not have yet. MyInstants then sees this device's network address and the sounds it asks for. Your list of sounds still syncs through your Matrix account either way."
);

/// A line about a problem with a clip's key, in the warning colour.
fn warning_line(cx: &gpui::App, text: String) -> AnyElement {
    let color = cx.theme().warning;
    h_flex()
        .gap(px(6.))
        .items_center()
        .text_size(kit::fs(12.))
        .text_color(color)
        .child(icon(Icon::Warning, px(14.)))
        .child(div().flex_1().min_w_0().child(text))
        .into_any_element()
}

/// A sound of the account this device does not have: not downloaded, and
/// downloaded when the user asks.
fn missing_row(sound: &SyncedSound, cx: &mut Context<SettingsView>) -> AnyElement {
    let downloading = soundboard_sync::is_downloading(&sound.path, cx);
    let controls = if downloading {
        div()
            .text_size(kit::fs(12.))
            .child(diddy_i18n::t!("Downloading…"))
            .into_any_element()
    } else {
        let path = sound.path.clone();
        button(
            cx,
            SharedString::from(format!("clip-download-{}", sound.path)),
            diddy_i18n::t!("Download"),
            Tone::Secondary,
            move |_, _, cx| soundboard_sync::download(vec![path.clone()], cx),
        )
        .into_any_element()
    };
    row(
        cx,
        sound.name.clone(),
        Some(diddy_i18n::t!("Not downloaded").into()),
        Some(controls),
    )
}

/// A length such as `1.4 s`.
fn duration_label(clip: &Clip) -> String {
    match clip.duration_ms {
        Some(ms) => format!("{:.1} s", ms as f64 / 1000.0),
        None => diddy_i18n::t!("Unreadable file").to_owned(),
    }
}

impl SettingsView {
    /// Runs a change of the library off the UI thread and reads it again.
    fn change_clips(
        &mut self,
        change: impl FnOnce(&Soundboard) -> Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.soundboard.busy {
            return;
        }
        let library = library(cx);
        let task = cx.background_spawn(async move { change(&library) });
        self.finish_change(task, cx);
    }

    fn add_clips(&mut self, cx: &mut Context<Self>) {
        if self.soundboard.busy {
            return;
        }
        let task = import_clips(library(cx), cx);
        self.finish_change(task, cx);
    }

    fn finish_change(&mut self, task: gpui::Task<Result<()>>, cx: &mut Context<Self>) {
        self.soundboard.busy = true;
        self.soundboard.error = None;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.soundboard.busy = false;
                match result {
                    Ok(()) => this.soundboard.edit = None,
                    Err(error) => this.soundboard.error = Some(format!("{error:#}").into()),
                }
                // Whoever shows or uses the library reads it again, this page
                // and the soundboard's keys included.
                crate::audio::library_changed(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn start_rename(
        &mut self,
        id: ClipId,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Name)
                .bare(true)
                .text_size(kit::field_size(cx))
        });
        input.update(cx, |input, cx| input.set_value(name, window, cx));
        cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let name = input.read(cx).value().to_owned();
                this.change_clips(move |library| library.rename(id, &name), cx);
            }
        })
        .detach();
        input.focus_handle(cx).focus(window, cx);
        self.soundboard.edit = Some(Edit::Rename(id, input));
        cx.notify();
    }

    /// Sets or clears the key that plays `id`.
    pub(super) fn set_clip_hotkey(
        &mut self,
        id: ClipId,
        hotkey: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.change_clips(move |library| library.set_hotkey(id, hotkey), cx);
    }

    fn pick_emoji(&mut self, id: ClipId, window: &mut Window, cx: &mut Context<Self>) {
        let recents = self
            .state
            .read(cx)
            .core()
            .data_dir()
            .join("emoji-recents.json");
        let picker = cx.new(|cx| EmojiPicker::new(recents, window, cx));
        picker.update(cx, |picker, cx| picker.focus_search(window, cx));
        cx.subscribe(&picker, move |this, _, event: &EmojiPickerEvent, cx| {
            match event {
                EmojiPickerEvent::Picked(emoji) => {
                    let emoji = emoji.clone();
                    this.change_clips(move |library| library.set_emoji(id, Some(emoji)), cx);
                }
                EmojiPickerEvent::Dismissed => this.soundboard.edit = None,
            }
            cx.notify();
        })
        .detach();
        self.soundboard.edit = Some(Edit::Emoji(id, picker));
        cx.notify();
    }

    pub(super) fn soundboard_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let add = button(
            cx,
            "clip-add",
            diddy_i18n::t!("Add sound"),
            Tone::Primary,
            cx.listener(|this, _, _, cx| this.add_clips(cx)),
        )
        .disabled(self.soundboard.busy);
        let import = button(
            cx,
            "clip-myinstants",
            diddy_i18n::t!("Import from MyInstants"),
            Tone::Secondary,
            cx.listener(|_, _, window, cx| {
                window.dispatch_action(Box::new(OpenMyInstantsImport), cx);
            }),
        );
        let missing = soundboard_sync::missing(cx);
        let download_all = (missing.len() > 1).then(|| {
            let paths: Vec<String> = missing.iter().map(|sound| sound.path.clone()).collect();
            button(
                cx,
                "clip-download-all",
                diddy_i18n::t!("Download all ({{count}})", count = missing.len()),
                Tone::Secondary,
                move |_, _, cx| soundboard_sync::download(paths.clone(), cx),
            )
        });
        let actions = h_flex()
            .gap(px(8.))
            .children(download_all)
            .child(import)
            .child(add)
            .into_any_element();

        // The rows borrow the view mutably, so they work on a copy.
        let clips = self.soundboard.clips.clone();
        let rows: Vec<AnyElement> = match &clips {
            None => vec![row(cx, diddy_i18n::t!("Loading sounds…"), None, None)],
            Some(clips) if clips.is_empty() && missing.is_empty() => vec![row(
                cx,
                diddy_i18n::t!("No sounds yet"),
                Some(
                    diddy_i18n::t!("Add short clips and play them for everyone from a call.")
                        .into(),
                ),
                None,
            )],
            Some(clips) => {
                let settings = prefs::current(cx);
                let keys = bindings(clips.iter().map(|clip| (clip.id, clip.hotkey.as_deref())));
                let problems = conflicts(&keys, &rivals(&settings));
                let names: HashMap<ClipId, String> = clips
                    .iter()
                    .map(|clip| (clip.id, clip.name.clone()))
                    .collect();
                clips
                    .iter()
                    .map(|clip| self.clip_row(clip, &problems, &names, cx))
                    .collect()
            }
        };
        let mut rows = rows;
        if clips.is_some() {
            rows.extend(missing.iter().map(|sound| missing_row(sound, cx)));
        }
        let mut children = vec![card(cx, rows)];
        children.push(self.auto_download_card(cx));
        if let Some(error) = soundboard_sync::download_error(cx) {
            children.push(error_line(cx, error));
        }
        let keys = crate::native::native(cx).is_none();
        if keys && clips.as_ref().is_some_and(|clips| !clips.is_empty()) {
            children.push(card(
                cx,
                vec![switch_row(
                    cx,
                    "soundboard-keys-background",
                    diddy_i18n::t!("Keys also in the background"),
                    Some(diddy_i18n::text(KEYS_BACKGROUND)),
                    prefs::get(cx).soundboard_hotkeys_background,
                    |on, _, cx| prefs::edit(cx, |s| s.soundboard_hotkeys_background = on),
                )],
            ));
        }
        children.push(kit::hint(
            cx,
            diddy_i18n::t!(
                "{{formats}} {{keys}}",
                formats = diddy_i18n::text(CLIP_FORMATS),
                keys = diddy_i18n::text(KEYS_HINT)
            ),
        ));
        if let Some(error) = self.soundboard.error.clone() {
            children.push(error_line(cx, error));
        }
        section_with(diddy_i18n::t!("Soundboard"), actions, children)
    }

    /// The switch for downloading synced sounds by itself, and its warning.
    fn auto_download_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let on = prefs::get(cx).soundboard_auto_download;
        let toggle = cx.listener(move |this, on: &bool, _, cx| {
            if *on {
                // Turning it on makes this device contact MyInstants: ask first.
                this.soundboard.confirm_auto_download = true;
            } else {
                this.soundboard.confirm_auto_download = false;
                prefs::edit(cx, |s| s.soundboard_auto_download = false);
                soundboard_sync::auto_download_changed(cx);
            }
            cx.notify();
        });
        let description = if on {
            diddy_i18n::text(AUTO_DOWNLOAD_WARNING)
        } else {
            diddy_i18n::text(AUTO_DOWNLOAD_OFF)
        };
        let mut rows = vec![switch_row(
            cx,
            "soundboard-auto-download",
            diddy_i18n::t!("Download synced sounds automatically"),
            Some(description),
            on || self.soundboard.confirm_auto_download,
            move |on, window, cx| toggle(&on, window, cx),
        )];
        if self.soundboard.confirm_auto_download {
            let confirm = button(
                cx,
                "soundboard-auto-download-confirm",
                diddy_i18n::t!("Turn on"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| {
                    this.soundboard.confirm_auto_download = false;
                    prefs::edit(cx, |s| s.soundboard_auto_download = true);
                    soundboard_sync::auto_download_changed(cx);
                    cx.notify();
                }),
            );
            let cancel = button(
                cx,
                "soundboard-auto-download-cancel",
                diddy_i18n::t!("Cancel"),
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.soundboard.confirm_auto_download = false;
                    cx.notify();
                }),
            );
            let controls = h_flex().gap(px(8.)).child(cancel).child(confirm);
            rows.push(row(
                cx,
                diddy_i18n::t!("Connect to MyInstants by itself?"),
                Some(diddy_i18n::text(AUTO_DOWNLOAD_WARNING).into()),
                Some(controls.into_any_element()),
            ));
        }
        card(cx, rows)
    }

    fn clip_row(
        &mut self,
        clip: &Clip,
        problems: &HashMap<ClipId, Vec<Conflict>>,
        names: &HashMap<ClipId, String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = clip.id;
        let name = clip.name.clone();
        let volume = clip.volume.min(100);
        let title = match &clip.emoji {
            Some(emoji) => format!("{emoji}  {name}"),
            None => name.clone(),
        };

        let play = IconButton::new(
            ("clip-play", id.as_u128() as u64),
            Icon::Play,
            diddy_i18n::t!("Play"),
        )
        .on_click(move |_, _, cx| play_clip(id, cx));
        let step = |cx: &mut Context<Self>,
                    key: &'static str,
                    glyph: Icon,
                    label: &'static str,
                    next: u8| {
            IconButton::new((key, id.as_u128() as u64), glyph, label)
                .disabled(next == volume)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_clips(move |library| library.set_volume(id, next), cx);
                }))
        };
        let quieter = step(
            cx,
            "clip-quieter",
            Icon::Minus,
            diddy_i18n::t!("Quieter"),
            volume.saturating_sub(VOLUME_STEP),
        );
        let louder = step(
            cx,
            "clip-louder",
            Icon::Plus,
            diddy_i18n::t!("Louder"),
            volume.saturating_add(VOLUME_STEP).min(100),
        );
        let recording = self.recording == Some(HotkeyTarget::Clip(id));
        let key = button(
            cx,
            ("clip-key", id.as_u128() as u64),
            match clip.hotkey.as_deref() {
                _ if recording => diddy_i18n::t!("Press a key…").to_owned(),
                Some(key) => format_hotkey(key),
                None => diddy_i18n::t!("Set key").to_owned(),
            },
            if recording {
                Tone::Primary
            } else {
                Tone::Secondary
            },
            cx.listener(move |this, _, _, cx| {
                let next = (this.recording != Some(HotkeyTarget::Clip(id)))
                    .then_some(HotkeyTarget::Clip(id));
                this.set_recording(next, cx);
                cx.notify();
            }),
        );
        let rename = button(
            cx,
            ("clip-rename", id.as_u128() as u64),
            diddy_i18n::t!("Rename"),
            Tone::Secondary,
            cx.listener(move |this, _, window, cx| this.start_rename(id, name.clone(), window, cx)),
        );
        let emoji = button(
            cx,
            ("clip-emoji", id.as_u128() as u64),
            diddy_i18n::t!("Emoji"),
            Tone::Secondary,
            cx.listener(move |this, _, window, cx| this.pick_emoji(id, window, cx)),
        );
        let delete = button(
            cx,
            ("clip-delete", id.as_u128() as u64),
            diddy_i18n::t!("Delete"),
            Tone::Quiet,
            cx.listener(move |this, _, _, cx| {
                this.soundboard.edit = Some(Edit::Delete(id));
                cx.notify();
            }),
        );

        let controls = h_flex()
            .flex_wrap()
            .gap(px(4.))
            .child(play)
            .child(quieter)
            .child(
                div()
                    .min_w(kit::fs(40.))
                    .text_center()
                    .text_size(kit::fs(12.))
                    .child(format!("{volume}%")),
            )
            .child(louder)
            .child(key)
            .child(rename)
            .child(emoji)
            .child(delete)
            .into_any_element();
        let description = Some(duration_label(clip).into());

        let mut below: Vec<AnyElement> = Vec::new();
        if recording {
            below.push(self.key_recording(clip, cx));
        }
        below.extend(self.clip_edit(clip, cx));
        for conflict in problems.get(&id).into_iter().flatten() {
            let other = match conflict {
                Conflict::Duplicate(other) => names.get(other).map(String::as_str),
                _ => None,
            };
            below.push(warning_line(cx, conflict_text(*conflict, other)));
        }
        if below.is_empty() {
            return row(cx, title, description, Some(controls));
        }
        let below = v_flex().gap(px(8.)).children(below).into_any_element();
        row_with(cx, title, description, Some(controls), below)
    }

    /// The row's lower part while its key is being recorded.
    fn key_recording(&mut self, clip: &Clip, cx: &mut Context<Self>) -> AnyElement {
        let id = clip.id;
        let cancel = button(
            cx,
            "clip-key-cancel",
            diddy_i18n::t!("Cancel"),
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                this.set_recording(None, cx);
                cx.notify();
            }),
        );
        let remove = clip.hotkey.is_some().then(|| {
            button(
                cx,
                "clip-key-remove",
                diddy_i18n::t!("Remove key"),
                Tone::Secondary,
                cx.listener(move |this, _, _, cx| {
                    this.set_clip_hotkey(id, None, cx);
                    this.set_recording(None, cx);
                }),
            )
        });
        h_flex()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .text_size(kit::fs(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(diddy_i18n::t!("Press the key now (Escape cancels).")),
            )
            .children(remove)
            .child(cancel)
            .into_any_element()
    }

    /// The row's lower part while this clip is being changed.
    fn clip_edit(&self, clip: &Clip, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = clip.id;
        let cancel = button(
            cx,
            "clip-edit-cancel",
            diddy_i18n::t!("Cancel"),
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                this.soundboard.cancel_edit();
                cx.notify();
            }),
        );
        let buttons = h_flex().gap(px(8.)).justify_end().child(cancel);
        Some(match self.soundboard.edit.as_ref()? {
            Edit::Rename(target, input) if *target == id => {
                let value = input.clone();
                let save = button(
                    cx,
                    "clip-rename-save",
                    diddy_i18n::t!("Save"),
                    Tone::Primary,
                    cx.listener(move |this, _, _, cx| {
                        let name = value.read(cx).value().to_owned();
                        this.change_clips(move |library| library.rename(id, &name), cx);
                    }),
                );
                h_flex()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(field(cx, input.clone())))
                    .child(buttons.child(save))
                    .into_any_element()
            }
            Edit::Emoji(target, picker) if *target == id => {
                let remove = clip.emoji.is_some().then(|| {
                    button(
                        cx,
                        "clip-emoji-remove",
                        diddy_i18n::t!("Remove emoji"),
                        Tone::Secondary,
                        cx.listener(move |this, _, _, cx| {
                            this.change_clips(move |library| library.set_emoji(id, None), cx);
                        }),
                    )
                });
                v_flex()
                    .gap(px(8.))
                    .child(picker.clone())
                    .child(buttons.children(remove))
                    .into_any_element()
            }
            Edit::Delete(target) if *target == id => {
                let source = clip.myinstants.clone();
                let confirm = button(
                    cx,
                    "clip-delete-confirm",
                    diddy_i18n::t!("Delete"),
                    Tone::Critical,
                    cx.listener(move |this, _, _, cx| {
                        if this.soundboard.busy {
                            return;
                        }
                        this.change_clips(move |library| library.delete(id), cx);
                        // Gone on the other devices too.
                        if let Some(source) = &source {
                            soundboard_sync::sound_removed(source, cx);
                        }
                    }),
                );
                h_flex()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .flex_1()
                            .gap(px(8.))
                            .text_size(kit::fs(12.))
                            .child(icon(Icon::Warning, px(16.)))
                            .child(diddy_i18n::t!("Delete “{{name}}”?", name = clip.name)),
                    )
                    .child(buttons.child(confirm))
                    .into_any_element()
            }
            _ => return None,
        })
    }
}

/// The soundboard on a phone: a list of the sounds, and a page for each.
impl SettingsView {
    fn known_clip(&self, id: ClipId) -> Option<&Clip> {
        self.soundboard
            .clips
            .as_ref()?
            .iter()
            .find(|clip| clip.id == id)
    }

    pub(super) fn clip_count(&self) -> Option<usize> {
        self.soundboard.clips.as_ref().map(Vec::len)
    }

    pub(super) fn clip_name(&self, id: ClipId) -> Option<String> {
        self.known_clip(id).map(|clip| clip.name.clone())
    }

    pub(super) fn soundboard_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let missing = soundboard_sync::missing(cx);
        let mut list = Cells::new();
        match &self.soundboard.clips {
            None => {
                list = list.cell(
                    Cell::new("clips-loading", diddy_i18n::t!("Loading sounds…")).end(End::Busy),
                )
            }
            Some(clips) if clips.is_empty() && missing.is_empty() => {
                list = list
                    .cell(Cell::new("clips-none", diddy_i18n::t!("No sounds yet")))
                    .note(diddy_i18n::t!(
                        "Add short clips and play them for everyone from a call."
                    ))
            }
            Some(clips) => {
                let clips: Vec<_> = clips.iter().map(|clip| self.clip_cell(clip, cx)).collect();
                list = list.cells(clips);
            }
        }
        for sound in &missing {
            let download = if soundboard_sync::is_downloading(&sound.path, cx) {
                End::Busy
            } else {
                let path = sound.path.clone();
                End::Own(cells::word(
                    "clip-download",
                    diddy_i18n::t!("Download"),
                    true,
                    &theme,
                    move |_, _, cx| soundboard_sync::download(vec![path.clone()], cx),
                ))
            };
            list = list.cell(
                Cell::new(
                    SharedString::from(format!("clip-missing-{}", sound.path)),
                    sound.name.clone(),
                )
                .detail(Some(diddy_i18n::t!("Not downloaded").into()))
                .end(download),
            );
        }
        let add = Cell::new("clip-add", diddy_i18n::t!("Add sound"));
        let mut more = Cells::new().cell(if self.soundboard.busy {
            add.end(End::Busy)
        } else {
            add.color(theme.primary)
                .on_press(cx.listener(|this, _, _, cx| this.add_clips(cx)))
        });
        more = more.cell(
            Cell::new("clip-myinstants", diddy_i18n::t!("Import from MyInstants"))
                .color(theme.primary)
                .on_press(|_, window, cx| {
                    window.dispatch_action(Box::new(OpenMyInstantsImport), cx)
                }),
        );
        if missing.len() > 1 {
            let paths: Vec<String> = missing.iter().map(|sound| sound.path.clone()).collect();
            more = more.cell(
                Cell::new(
                    "clip-download-all",
                    diddy_i18n::t!("Download all ({{count}})", count = missing.len()),
                )
                .color(theme.primary)
                .on_press(move |_, _, cx| soundboard_sync::download(paths.clone(), cx)),
            );
        }
        let more = more
            .note(diddy_i18n::text(CLIP_FORMATS))
            .error(self.soundboard.error.clone());
        vec![list, more, self.auto_download_cells(cx)]
    }

    fn clip_cell(&self, clip: &Clip, cx: &mut Context<Self>) -> Cell {
        let id = clip.id;
        let play = IconButton::new(
            ("clip-play", id.as_u128() as u64),
            Icon::Play,
            diddy_i18n::t!("Play"),
        )
        .on_click(move |_, _, cx| play_clip(id, cx));
        let sign = div()
            .text_size(px(24.))
            .line_height(px(29.))
            .children(clip.emoji.clone())
            .when(clip.emoji.is_none(), |el| {
                el.child(icon(Icon::VolumeHigh, px(22.)).color(cx.theme().muted_foreground))
            });
        Cell::new(("clip", id.as_u128() as u64), clip.name.clone())
            .picture(sign, 29.)
            .detail(Some(duration_label(clip).into()))
            .end(End::Own(
                h_flex()
                    .child(play)
                    .child(cells::chevron(cx.theme()))
                    .into_any_element(),
            ))
            .on_press(
                cx.listener(move |this, _, window, cx| this.push(Screen::Clip(id), window, cx)),
            )
    }

    /// Downloading by itself makes this device contact MyInstants: that is asked first.
    fn auto_download_cells(&self, cx: &mut Context<Self>) -> Cells {
        let on = prefs::get(cx).soundboard_auto_download;
        let view = cx.weak_entity();
        Cells::new()
            .cell(switch_cell(
                "soundboard-auto-download",
                diddy_i18n::t!("Download synced sounds automatically"),
                on,
                false,
                move |on, _, cx| {
                    let set = move |on: bool, cx: &mut gpui::App| {
                        prefs::edit(cx, |s| s.soundboard_auto_download = on);
                        soundboard_sync::auto_download_changed(cx);
                    };
                    if !on {
                        return set(false, cx);
                    }
                    view.update(cx, |this, cx| {
                        this.ask(
                            Ask::new(diddy_i18n::t!("Turn on"), move |_, _, cx| set(true, cx))
                                .harmless()
                                .title(diddy_i18n::t!("Connect to MyInstants by itself?"))
                                .text(diddy_i18n::text(AUTO_DOWNLOAD_WARNING)),
                            cx,
                        )
                    })
                    .ok();
                },
            ))
            .note(diddy_i18n::text(if on {
                AUTO_DOWNLOAD_WARNING
            } else {
                AUTO_DOWNLOAD_OFF
            }))
            .error(soundboard_sync::download_error(cx).map(Into::into))
    }

    pub(super) fn clip_cells(
        &self,
        id: ClipId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let Some(clip) = self.known_clip(id).cloned() else {
            return vec![Cells::new().note(diddy_i18n::t!("This sound is gone."))];
        };
        let name = clip.name.clone();
        let name_cell = match &self.soundboard.edit {
            Some(Edit::Rename(target, input)) if *target == id => {
                let value = input.clone();
                let save = cells::word(
                    "clip-rename-save",
                    diddy_i18n::t!("Save"),
                    !self.soundboard.busy,
                    &theme,
                    cx.listener(move |this, _, _, cx| {
                        let name = value.read(cx).value().to_owned();
                        this.change_clips(move |library| library.rename(id, &name), cx);
                    }),
                );
                cells::field("clip-name", None, input.clone(), End::Own(save), &theme)
            }
            _ => Cell::new("clip-name", diddy_i18n::t!("Name"))
                .value(Some(name.clone().into()))
                .end(End::Chevron)
                .on_press(cx.listener({
                    let name = name.clone();
                    move |this, _, window, cx| this.start_rename(id, name.clone(), window, cx)
                })),
        };
        let mut look = Cells::new().cell(name_cell).cell(
            Cell::new("clip-emoji", diddy_i18n::t!("Emoji"))
                .value(Some(
                    clip.emoji
                        .clone()
                        .unwrap_or_else(|| diddy_i18n::t!("None").to_owned())
                        .into(),
                ))
                .end(End::Chevron)
                .on_press(cx.listener(move |this, _, window, cx| this.pick_emoji(id, window, cx))),
        );
        if let Some(Edit::Emoji(target, picker)) = &self.soundboard.edit
            && *target == id
        {
            look = look.cell(Cell::own("clip-emoji-picker", picker.clone()));
        }
        if clip.emoji.is_some() {
            look = look.cell(
                Cell::new("clip-emoji-remove", diddy_i18n::t!("Remove emoji"))
                    .color(theme.danger)
                    .on_press(cx.listener(move |this, _, _, cx| {
                        this.change_clips(move |library| library.set_emoji(id, None), cx)
                    })),
            );
        }
        let end = |glyph| Some(icon(glyph, px(20.)).into_any_element());
        let view = cx.weak_entity();
        let volume = cells::slider(
            cx,
            window,
            "clip-volume",
            f32::from(clip.volume.min(100)),
            (0., 100., f32::from(VOLUME_STEP)),
            end(Icon::VolumeMute),
            end(Icon::VolumeHigh),
            None,
            move |value, _, cx| {
                view.update(cx, |this, cx| {
                    this.change_clips(move |library| library.set_volume(id, value as u8), cx)
                })
                .ok();
            },
        );
        let source = clip.myinstants.clone();
        let delete = Cell::new("clip-delete", diddy_i18n::t!("Delete"))
            .color(theme.danger)
            .on_press(cx.listener(move |this, _, _, cx| {
                let source = source.clone();
                this.ask(
                    Ask::new(diddy_i18n::t!("Delete"), move |this, window, cx| {
                        if this.soundboard.busy {
                            return;
                        }
                        this.change_clips(move |library| library.delete(id), cx);
                        // Gone on the other devices too.
                        if let Some(source) = &source {
                            soundboard_sync::sound_removed(source, cx);
                        }
                        this.go_back(window, cx);
                    })
                    .title(diddy_i18n::t!("Delete “{{name}}”?", name = name)),
                    cx,
                );
            }));
        vec![
            Cells::new()
                .cell(
                    Cell::new("clip-listen", diddy_i18n::t!("Listen"))
                        .color(theme.primary)
                        .value(Some(duration_label(&clip).into()))
                        .on_press(move |_, _, cx| play_clip(id, cx)),
                )
                .cell(Cell::own("clip-volume-cell", volume)),
            look,
            Cells::new()
                .cell(delete)
                .error(self.soundboard.error.clone()),
        ]
    }
}

fn play_clip(id: ClipId, cx: &mut gpui::App) {
    let audio = cx.global::<Audio>();
    audio.player.play_clip(&audio.soundboard, id);
}
