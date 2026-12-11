//! The "Soundboard" section of Settings → Calls & Audio: add, preview,
//! rename, give an emoji, set the volume of and delete the clips.

use anyhow::Result;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Focusable as _, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, card, error_line, field, pill, row, row_with, section_with};
use crate::audio::{Audio, CLIP_FORMATS, Clip, ClipId, Soundboard, import_clips};
use crate::components::{InputEvent, TextInput, h_flex, icon, v_flex};
use crate::emoji::{EmojiPicker, EmojiPickerEvent};
use crate::icons::Icon;
use crate::soundboard_sync;
use crate::views::myinstants::OpenMyInstantsImport;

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
}

impl SoundboardState {
    pub fn refresh(&mut self, cx: &mut Context<SettingsView>) {
        *self = Self::default();
        load(cx);
    }

    /// Closes a rename, emoji or delete in progress; returns whether there was one.
    pub fn cancel_edit(&mut self) -> bool {
        self.edit.take().is_some()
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

/// A length such as `1.4 s`.
fn duration_label(clip: &Clip) -> String {
    match clip.duration_ms {
        Some(ms) => format!("{:.1} s", ms as f64 / 1000.0),
        None => "Unreadable file".to_owned(),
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
                load(cx);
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
        let input = cx.new(|cx| TextInput::new(window, cx).bare(true).text_size(13.));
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

    fn pick_emoji(&mut self, id: ClipId, window: &mut Window, cx: &mut Context<Self>) {
        let recents = self
            .state
            .read(cx)
            .core()
            .data_dir()
            .join("emoji-recents.json");
        let picker = cx.new(|cx| EmojiPicker::new(recents, window, cx));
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
        let add = pill(
            cx,
            "clip-add",
            "Add sound",
            Tone::Primary,
            cx.listener(|this, _, _, cx| this.add_clips(cx)),
        )
        .when(self.soundboard.busy, |el| el.opacity(0.6));
        let import = pill(
            cx,
            "clip-myinstants",
            "Import from MyInstants",
            Tone::Secondary,
            cx.listener(|_, _, window, cx| {
                window.dispatch_action(Box::new(OpenMyInstantsImport), cx);
            }),
        );
        let actions = h_flex()
            .gap(px(8.))
            .child(import)
            .child(add)
            .into_any_element();

        // The rows borrow the view mutably, so they work on a copy.
        let clips = self.soundboard.clips.clone();
        let rows: Vec<AnyElement> = match &clips {
            None => vec![row(cx, "Loading sounds…", None, None)],
            Some(clips) if clips.is_empty() => vec![row(
                cx,
                "No sounds yet",
                Some("Add short clips and play them for everyone from a call.".into()),
                None,
            )],
            Some(clips) => clips.iter().map(|clip| self.clip_row(clip, cx)).collect(),
        };
        let mut children = vec![card(cx, rows), kit::hint(cx, CLIP_FORMATS)];
        if let Some(error) = self.soundboard.error.clone() {
            children.push(error_line(cx, error));
        }
        section_with("Soundboard", actions, children)
    }

    fn clip_row(&mut self, clip: &Clip, cx: &mut Context<Self>) -> AnyElement {
        let id = clip.id;
        let name = clip.name.clone();
        let volume = clip.volume.min(100);
        let title = match &clip.emoji {
            Some(emoji) => format!("{emoji}  {name}"),
            None => name.clone(),
        };

        let play = kit::icon_square(cx, ("clip-play", id.as_u128() as u64), Icon::Play).on_click(
            move |_, _, cx| {
                let audio = cx.global::<Audio>();
                audio.player.play_clip(&audio.soundboard, id);
            },
        );
        let step = |cx: &mut Context<Self>, key: &'static str, glyph: Icon, next: u8| {
            kit::icon_square(cx, (key, id.as_u128() as u64), glyph)
                .when(next == volume, |el| el.opacity(0.4))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_clips(move |library| library.set_volume(id, next), cx);
                }))
        };
        let quieter = step(
            cx,
            "clip-quieter",
            Icon::Minus,
            volume.saturating_sub(VOLUME_STEP),
        );
        let louder = step(
            cx,
            "clip-louder",
            Icon::Plus,
            volume.saturating_add(VOLUME_STEP).min(100),
        );
        let rename = pill(
            cx,
            ("clip-rename", id.as_u128() as u64),
            "Rename",
            Tone::Secondary,
            cx.listener(move |this, _, window, cx| this.start_rename(id, name.clone(), window, cx)),
        );
        let emoji = pill(
            cx,
            ("clip-emoji", id.as_u128() as u64),
            "Emoji",
            Tone::Secondary,
            cx.listener(move |this, _, window, cx| this.pick_emoji(id, window, cx)),
        );
        let delete = pill(
            cx,
            ("clip-delete", id.as_u128() as u64),
            "Delete",
            Tone::Quiet,
            cx.listener(move |this, _, _, cx| {
                this.soundboard.edit = Some(Edit::Delete(id));
                cx.notify();
            }),
        );

        let controls = h_flex()
            .gap(px(6.))
            .child(play)
            .child(quieter)
            .child(
                div()
                    .w(px(40.))
                    .text_center()
                    .text_size(kit::fs(12.))
                    .child(format!("{volume}%")),
            )
            .child(louder)
            .child(rename)
            .child(emoji)
            .child(delete)
            .into_any_element();
        let description = Some(duration_label(clip).into());

        match self.clip_edit(clip, cx) {
            Some(below) => row_with(cx, title, description, Some(controls), below),
            None => row(cx, title, description, Some(controls)),
        }
    }

    /// The row's lower part while this clip is being changed.
    fn clip_edit(&self, clip: &Clip, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = clip.id;
        let cancel = pill(
            cx,
            "clip-edit-cancel",
            "Cancel",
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
                let save = pill(
                    cx,
                    "clip-rename-save",
                    "Save",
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
                    pill(
                        cx,
                        "clip-emoji-remove",
                        "Remove emoji",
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
                let confirm = pill(
                    cx,
                    "clip-delete-confirm",
                    "Delete",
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
                            .child(format!("Delete “{}”?", clip.name)),
                    )
                    .child(buttons.child(confirm))
                    .into_any_element()
            }
            _ => return None,
        })
    }
}
