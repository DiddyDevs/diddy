//! The soundboard of the control bar: the clips as a grid; a click plays one
//! for everybody in the call and for us.

use diddy_core::CallStatus;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use crate::audio::{Audio, CLIP_FORMATS, Clip, ClipId, clip_audio, import_clips};
use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::myinstants::OpenMyInstantsImport;
use crate::views::settings::kit;

pub(in crate::views) struct SoundboardMenu {
    state: Entity<AppState>,
    /// `None` while loading.
    clips: Option<Vec<Clip>>,
    /// A clip is being handed to the call, or files are being added.
    busy: bool,
    error: Option<SharedString>,
    /// Something else took over: the menu is to close.
    done: bool,
}

impl SoundboardMenu {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        // Deafening and reconnecting change what can be played.
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let mut menu = Self {
            state,
            clips: None,
            busy: false,
            error: None,
            done: false,
        };
        menu.reload(cx);
        menu
    }

    pub(super) fn done(&self) -> bool {
        self.done
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let library = cx.global::<Audio>().soundboard.clone();
        let list = cx.background_spawn(async move { library.list() });
        cx.spawn(async move |this, cx| {
            let result = list.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(clips) => this.clips = Some(clips),
                    Err(error) => {
                        this.clips = Some(Vec::new());
                        this.error = Some(crate::call_state::error_text(&error).into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn play(&mut self, id: ClipId, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let library = cx.global::<Audio>().soundboard.clone();
        let volume = prefs::get(cx).sound_volume;
        let core = self.state.read(cx).core().clone();
        let decoded = cx.background_spawn(async move { clip_audio(&library, id, volume) });
        cx.spawn(async move |this, cx| {
            let result = match decoded.await {
                Ok(clip) => core.play_soundboard_clip(clip).await,
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.error = result
                    .err()
                    .map(|error| crate::call_state::error_text(&error).into());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let library = cx.global::<Audio>().soundboard.clone();
        let import = import_clips(library, cx);
        cx.spawn(async move |this, cx| {
            let result = import.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.error = result
                    .err()
                    .map(|error| crate::call_state::error_text(&error).into());
                // Some of several files may have been added all the same.
                this.reload(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn tile(&self, clip: &Clip, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let id = clip.id;
        let name: SharedString = clip.name.clone().into();
        v_flex()
            .id(id)
            .w(px(100.))
            .h(px(64.))
            .px(px(6.))
            .gap(px(2.))
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .bg(theme.surface_variant)
            .child(match &clip.emoji {
                Some(emoji) => div()
                    .text_size(fs(20.))
                    .child(emoji.clone())
                    .into_any_element(),
                None => icon(Icon::Play, px(16.)).into_any_element(),
            })
            .child(
                div()
                    .w_full()
                    .text_center()
                    .truncate()
                    .text_size(fs(font_size::CAPTION))
                    .child(name.clone()),
            )
            .tooltip(move |_, cx| Tooltip::text(name.clone(), cx))
            .map(|tile| {
                if enabled {
                    tile.cursor_pointer()
                        .hover(move |el| el.bg(theme.list_hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.play(id, cx)))
                } else {
                    tile.opacity(0.5)
                }
            })
            .into_any_element()
    }
}

impl Render for SoundboardMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (connected, deafened) = self
            .state
            .read(cx)
            .calls
            .session
            .as_ref()
            .map_or((false, false), |session| {
                (session.status == CallStatus::Connected, session.deafened)
            });
        let enabled = connected && !deafened;
        let note = |text: SharedString| {
            div()
                .px(px(4.))
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let empty = self.clips.as_ref().is_some_and(Vec::is_empty);
        let tiles: Vec<_> = self
            .clips
            .iter()
            .flatten()
            .map(|clip| self.tile(clip, enabled, cx))
            .collect();

        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .justify_between()
                    .pl(px(4.))
                    .child(
                        div()
                            .text_size(fs(font_size::CALLOUT))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Soundboard")),
                    )
                    .child(
                        kit::button(
                            cx,
                            "soundboard-add",
                            diddy_i18n::t!("Add sound"),
                            kit::Tone::Secondary,
                            cx.listener(|this, _, _, cx| this.add(cx)),
                        )
                        .when(self.busy, |el| el.opacity(0.6)),
                    ),
            )
            .when(self.clips.is_none(), |el| {
                el.child(note(diddy_i18n::t!("Loading sounds…").into()))
            })
            .when(empty, |el| {
                el.child(note(
                    diddy_i18n::t!(
                        "No sounds yet. Add short clips ({{formats}}) and click them to play for everyone in the call.",
                        formats = CLIP_FORMATS
                    )
                    .into(),
                ))
            })
            .when(deafened && !empty, |el| {
                el.child(note(
                    diddy_i18n::t!("Undeafen to use the soundboard.").into(),
                ))
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .px(px(4.))
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .id("soundboard-clips")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .child(h_flex().flex_wrap().gap(px(8.)).children(tiles)),
            )
            .child(kit::button(
                cx,
                "soundboard-myinstants",
                diddy_i18n::t!("Import from MyInstants"),
                kit::Tone::Secondary,
                cx.listener(|this, _, window, cx| {
                    window.dispatch_action(Box::new(OpenMyInstantsImport), cx);
                    // A menu is drawn above everything, the dialog included.
                    this.done = true;
                    cx.notify();
                }),
            ))
    }
}
