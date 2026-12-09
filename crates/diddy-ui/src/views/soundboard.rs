use std::rc::Rc;

use anyhow::{Result, anyhow};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, PathPromptOptions, Window, div, px,
};

use crate::audio::{Audio, Clip, ClipId, Soundboard};
use crate::components::{Button, InputEvent, TextInput, h_flex, v_flex};
use crate::emoji::{EmojiPicker, EmojiPickerEvent};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

enum Edit {
    Rename(ClipId, Entity<TextInput>),
    Emoji(ClipId, Entity<EmojiPicker>),
    Delete(ClipId),
}

pub(super) struct SoundboardSettings {
    library: Soundboard,
    clips: Vec<Clip>,
    busy: bool,
    error: Option<String>,
    edit: Option<Edit>,
}

impl SoundboardSettings {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            library: cx.global::<Audio>().soundboard.clone(),
            clips: Vec::new(),
            busy: false,
            error: None,
            edit: None,
        };
        view.run(cx, |_| Ok(()));
        view
    }

    fn finish(&mut self, result: Result<Vec<Clip>>, cx: &mut Context<Self>) {
        self.busy = false;
        match result {
            Ok(clips) => {
                self.clips = clips;
                self.edit = None;
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
        cx.notify();
    }

    fn run(
        &mut self,
        cx: &mut Context<Self>,
        operation: impl FnOnce(&Soundboard) -> Result<()> + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let library = self.library.clone();
        let task = cx.background_spawn(async move {
            operation(&library)?;
            load_clips(&library)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.finish(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import soundboard clip".into()),
        });
        let library = self.library.clone();
        cx.spawn(async move |this, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            library.import(&paths[0])?;
                            load_clips(&library)
                        })
                        .await;
                    Some(result)
                }
                Ok(Ok(_)) => None,
                Ok(Err(error)) => Some(Err(error)),
                Err(_) => Some(Err(anyhow!("Could not open the file picker."))),
            };
            let _ = this.update(cx, |this, cx| match result {
                Some(result) => this.finish(result, cx),
                None => {
                    this.busy = false;
                    cx.notify();
                }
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
        let input = cx.new(|cx| TextInput::new(window, cx).placeholder("Clip name"));
        input.update(cx, |input, cx| input.set_value(name, window, cx));
        cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let name = input.read(cx).value().to_owned();
                this.run(cx, move |library| library.rename(id, &name));
            }
        })
        .detach();
        input.focus_handle(cx).focus(window, cx);
        self.edit = Some(Edit::Rename(id, input));
        self.error = None;
        cx.notify();
    }

    fn pick_emoji(&mut self, id: ClipId, window: &mut Window, cx: &mut Context<Self>) {
        let recents = AppState::global(cx)
            .read(cx)
            .core()
            .data_dir()
            .join("emoji-recents.json");
        let picker = cx.new(|cx| EmojiPicker::new(recents, window, cx));
        cx.subscribe(
            &picker,
            move |this, _, event: &EmojiPickerEvent, cx| match event {
                EmojiPickerEvent::Picked(emoji) => {
                    let emoji = emoji.clone();
                    this.run(cx, move |library| library.set_emoji(id, Some(emoji)));
                }
                EmojiPickerEvent::Dismissed => this.cancel_edit(cx),
            },
        )
        .detach();
        self.edit = Some(Edit::Emoji(id, picker));
        self.error = None;
        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            self.edit = None;
            self.error = None;
            cx.notify();
        }
    }

    fn render_clip(&self, clip: &Clip, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let id = clip.id;
        let name = clip.name.clone();
        let volume = clip.volume.min(100);
        let editing = self.edit.is_some();
        let controls = h_flex()
            .gap_1()
            .flex_wrap()
            .child(
                Button::new("clip-preview", "Preview")
                    .disabled(self.busy)
                    .on_click(move |_, _, cx| {
                        let audio = cx.global::<Audio>();
                        audio.player.play_clip(&audio.soundboard, id);
                    }),
            )
            .child(
                Button::new("clip-rename", "Rename")
                    .disabled(self.busy || editing)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_rename(id, name.clone(), window, cx)
                    })),
            )
            .child(
                Button::new("clip-emoji", "Change emoji")
                    .disabled(self.busy || editing)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.pick_emoji(id, window, cx)),
                    ),
            )
            .child(
                Button::new("clip-delete", "Delete")
                    .disabled(self.busy || editing)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit = Some(Edit::Delete(id));
                        this.error = None;
                        cx.notify();
                    })),
            );

        v_flex()
            .id(id)
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_lg().child(clip_icon(clip)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(clip.name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                clip.duration_ms.map_or_else(
                                    || "Duration unavailable".to_owned(),
                                    |ms| format!("{:.2} s", ms as f64 / 1000.0),
                                ),
                            )),
                    )
                    .child(volume_stepper(volume, self.busy || editing, {
                        let view = cx.entity();
                        move |volume, cx| {
                            view.update(cx, |this, cx| {
                                this.run(cx, move |library| library.set_volume(id, volume));
                            })
                        }
                    })),
            )
            .child(controls)
            .children(self.render_edit(clip, cx))
            .into_any_element()
    }

    fn render_edit(&self, clip: &Clip, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = clip.id;
        let cancel = || {
            Button::new("clip-cancel", "Cancel")
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)))
        };
        Some(match self.edit.as_ref()? {
            Edit::Rename(target, input) if *target == id => {
                let input = input.clone();
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(input.clone()))
                    .child(cancel())
                    .child(
                        Button::new("clip-rename-save", "Save")
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let name = input.read(cx).value().to_owned();
                                this.run(cx, move |library| library.rename(id, &name));
                            })),
                    )
                    .into_any_element()
            }
            Edit::Emoji(target, picker) if *target == id => v_flex()
                .gap_2()
                .child(picker.clone())
                .child(
                    h_flex()
                        .gap_2()
                        .child(cancel())
                        .when(clip.emoji.is_some(), |el| {
                            el.child(
                                Button::new("clip-emoji-clear", "Remove emoji")
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run(cx, move |library| library.set_emoji(id, None));
                                    })),
                            )
                        }),
                )
                .into_any_element(),
            Edit::Delete(target) if *target == id => h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child("Delete this soundboard clip?"),
                )
                .child(cancel())
                .child(
                    Button::new("clip-delete-confirm", "Delete clip")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run(cx, move |library| library.delete(id));
                        })),
                )
                .into_any_element(),
            _ => return None,
        })
    }
}

impl Render for SoundboardSettings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let clips: Vec<_> = self
            .clips
            .iter()
            .map(|clip| self.render_clip(clip, cx))
            .collect();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("WAV, MP3, FLAC or Ogg · Up to 5 seconds and 1 MB"),
                    )
                    .child(
                        Button::new("import-clip", "Import clip")
                            .primary()
                            .loading(self.busy)
                            .disabled(self.edit.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.import(cx))),
                    ),
            )
            .children(self.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.danger)
                    .child(error.clone())
            }))
            .when(
                clips.is_empty() && !self.busy && self.error.is_none(),
                |el| {
                    el.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("No clips yet."),
                    )
                },
            )
            .children(clips)
    }
}

fn load_clips(library: &Soundboard) -> Result<Vec<Clip>> {
    let mut clips = library.list()?;
    for clip in &mut clips {
        clip.duration_ms = library.duration_ms(clip).ok();
    }
    Ok(clips)
}

pub(super) fn clip_icon(clip: &Clip) -> String {
    clip.emoji.clone().unwrap_or_else(|| "♪".to_owned())
}

pub(super) fn volume_stepper(
    volume: u8,
    disabled: bool,
    on_change: impl Fn(u8, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let on_change = Rc::new(on_change);
    let quieter = Rc::clone(&on_change);
    h_flex()
        .id("volume-stepper")
        .gap_1()
        .child(
            Button::new("volume-down", "−")
                .disabled(disabled || volume == 0)
                .on_click(move |_, _, cx| quieter(volume.saturating_sub(5), cx)),
        )
        .child(
            div()
                .w(px(42.))
                .text_center()
                .text_sm()
                .child(format!("{volume}%")),
        )
        .child(
            Button::new("volume-up", "+")
                .disabled(disabled || volume >= 100)
                .on_click(move |_, _, cx| on_change((volume + 5).min(100), cx)),
        )
}
