//! The soundboard of the control bar: the clips as a grid; a click plays one
//! for everybody in the call and for us, and stops it while it plays.

use diddy_core::CallStatus;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use super::widgets::popover_title;
use crate::audio::{Audio, CLIP_FORMATS, Clip, ClipId, import_clips};
use crate::components::{
    Button, EmptyState, IconButton, Tooltip, focus, h_flex, icon, skeleton, v_flex,
};
use crate::icons::Icon;
use crate::soundboard_player::{self, NowPlaying};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::myinstants::OpenMyInstantsImport;

const CLIP_WIDTH: f32 = 108.;
const CLIP_GAP: f32 = 8.;

/// Of the menu: three clips next to each other, and its padding and border on both sides.
pub(super) const MENU_WIDTH: f32 = 3. * CLIP_WIDTH + 2. * CLIP_GAP + 2. * (8. + 1.);

pub(in crate::views) struct SoundboardMenu {
    state: Entity<AppState>,
    /// `None` while loading.
    clips: Option<Vec<Clip>>,
    /// Files are being added.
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
        cx.observe_global::<NowPlaying>(|_, cx| cx.notify())
            .detach();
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
        self.error = None;
        let played = soundboard_player::toggle(id, cx);
        cx.spawn(async move |this, cx| {
            let result = played.await;
            let _ = this.update(cx, |this, cx| {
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
        let playing = cx.global::<NowPlaying>().clip() == Some(id);
        let surface = if playing {
            theme.primary.opacity(0.18)
        } else {
            theme.surface_variant
        };
        let tile = v_flex()
            .id(id)
            .w(px(CLIP_WIDTH))
            .min_h(fs(64.))
            .px(px(6.))
            .py(px(8.))
            .gap(px(4.))
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .bg(surface)
            // As high for each of them, so the name stays where it is.
            .child(
                h_flex()
                    .h(fs(24.))
                    .justify_center()
                    .child(match &clip.emoji {
                        // A stop sign, as on any player.
                        _ if playing => div()
                            .size(px(14.))
                            .rounded(px(3.))
                            .bg(theme.primary)
                            .into_any_element(),
                        Some(emoji) => div()
                            .text_size(fs(20.))
                            .line_height(fs(24.))
                            .child(emoji.clone())
                            .into_any_element(),
                        None => icon(Icon::Play, px(18.)).into_any_element(),
                    }),
            )
            .child(
                div()
                    .w_full()
                    .text_center()
                    .truncate()
                    .text_size(fs(font_size::CAPTION))
                    .child(name.clone()),
            )
            .tooltip(move |_, cx| {
                let text = if playing {
                    diddy_i18n::t!("Stop {{name}}", name = name.as_ref()).into()
                } else {
                    name.clone()
                };
                Tooltip::text(text, cx)
            });
        if !enabled {
            return tile.opacity(0.5).into_any_element();
        }
        let hover = surface.blend(theme.list_hover);
        focus::control(tile, &theme)
            .cursor_pointer()
            .hover(move |el| el.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| this.play(id, cx)))
            .into_any_element()
    }

    fn import_from_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.dispatch_action(Box::new(OpenMyInstantsImport), cx);
        // A menu is drawn above everything, the dialog included.
        self.done = true;
        cx.notify();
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
                .px(px(8.))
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

        let import = |id: &'static str| {
            Button::new(id, diddy_i18n::t!("Import from MyInstants"))
                .on_click(cx.listener(|this, _, window, cx| this.import_from_web(window, cx)))
        };
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .child(popover_title(diddy_i18n::t!("Soundboard")))
                    .when(!empty, |el| {
                        el.child(
                            IconButton::new(
                                "soundboard-add",
                                Icon::Plus,
                                diddy_i18n::t!("Add sound"),
                            )
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
                        )
                    }),
            )
            .when(self.clips.is_none(), |el| {
                el.child(
                    h_flex()
                        .gap(px(CLIP_GAP))
                        .children((0..3).map(|_| skeleton(px(CLIP_WIDTH), px(64.), &theme))),
                )
            })
            .when(empty, |el| {
                el.child(
                    EmptyState::new(Icon::VolumeHigh, diddy_i18n::t!("No sounds yet"))
                        .compact()
                        .text(diddy_i18n::t!(
                            "Add short clips ({{formats}}) and click them to play for everyone in the call.",
                            formats = CLIP_FORMATS
                        ))
                        .action(
                            Button::new("soundboard-add-first", diddy_i18n::t!("Add sound"))
                                .primary()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
                        )
                        .action(import("soundboard-myinstants-first")),
                )
            })
            .when(deafened && !empty, |el| {
                el.child(note(
                    diddy_i18n::t!("Undeafen to use the soundboard.").into(),
                ))
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .px(px(8.))
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .when(!tiles.is_empty(), |el| {
                el.child(
                    div()
                        .id("soundboard-clips")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .child(h_flex().flex_wrap().gap(px(CLIP_GAP)).children(tiles)),
                )
                .child(h_flex().child(import("soundboard-myinstants")))
            })
    }
}
