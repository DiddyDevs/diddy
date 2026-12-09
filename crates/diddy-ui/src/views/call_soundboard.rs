use diddy_core::CallStatus;
use gpui::prelude::*;
use gpui::{Context, Entity, FocusHandle, Window, anchored, deferred, div, px};

use super::soundboard::clip_icon;
use crate::audio::{Audio, Clip, ClipId};
use crate::components::{Button, Tooltip, h_flex, v_flex};
use crate::settings;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

pub(super) struct CallSoundboard {
    state: Entity<AppState>,
    focus: FocusHandle,
    open_room: Option<String>,
    generation: u64,
    clips: Vec<Clip>,
    loading: bool,
    sending: bool,
    error: Option<String>,
}

impl CallSoundboard {
    pub(super) fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |this, state, cx| {
            if this.open_room.is_some()
                && this.open_room.as_deref() != state.read(cx).calls.active_room()
            {
                this.close(cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            state,
            focus: cx.focus_handle(),
            open_room: None,
            generation: 0,
            clips: Vec::new(),
            loading: false,
            sending: false,
            error: None,
        }
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.open_room = None;
        cx.notify();
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_room.is_some() {
            self.close(cx);
            return;
        }
        let Some(room) = self.state.read(cx).calls.active_room() else {
            return;
        };
        self.open_room = Some(room.to_owned());
        self.generation = self.generation.wrapping_add(1);
        self.clips.clear();
        self.loading = true;
        self.sending = false;
        self.error = None;
        self.focus.focus(window, cx);

        let generation = self.generation;
        let library = cx.global::<Audio>().soundboard.clone();
        let result = cx.background_spawn(async move { library.list() });
        cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && this.open_room.is_some() {
                    this.loading = false;
                    match result {
                        Ok(clips) => this.clips = clips,
                        Err(error) => this.error = Some(format!("{error:#}")),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn play(&mut self, clip: ClipId, cx: &mut Context<Self>) {
        let Some(room) = self.open_room.clone() else {
            return;
        };
        if self.sending {
            return;
        }
        self.sending = true;
        self.error = None;
        let generation = self.generation;
        let volume = settings::current(cx).audio.volume;
        let result = self
            .state
            .read(cx)
            .core()
            .play_call_soundboard(room, clip, volume);
        cx.spawn(async move |this, cx| {
            let error = result.await.err().map(|error| format!("{error:#}"));
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && this.open_room.is_some() {
                    this.sending = false;
                    this.error = error;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for CallSoundboard {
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
        let open = self.open_room.is_some();
        let button = Button::new("call-soundboard", "Soundboard")
            .disabled(!connected && !open)
            .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx)));
        let button = if open { button.primary() } else { button };

        div().relative().child(button).when(open, |el| {
            let disabled = !connected || deafened || self.sending;
            let tiles = self.clips.iter().map(|clip| {
                let id = clip.id;
                let name = clip.name.clone();
                v_flex()
                    .id(id)
                    .w(px(100.))
                    .h(px(64.))
                    .p_2()
                    .justify_center()
                    .items_center()
                    .rounded_md()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .child(div().text_lg().child(clip_icon(clip)))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_xs()
                            .truncate()
                            .child(clip.name.clone()),
                    )
                    .tooltip(move |_, cx| Tooltip::text(name.clone(), cx))
                    .when(disabled, |tile| tile.opacity(0.55))
                    .when(!disabled, |tile| {
                        tile.cursor_pointer()
                            .hover(|tile| tile.bg(theme.list_hover))
                            .on_click(cx.listener(move |this, _, _, cx| this.play(id, cx)))
                    })
            });
            let message = if deafened {
                Some("Undeafen to use the soundboard.")
            } else if self.loading {
                Some("Loading clips…")
            } else if self.clips.is_empty() && self.error.is_none() {
                Some("Import clips in Settings to use them here.")
            } else {
                None
            };
            el.child(
                div().absolute().left_0().top_full().mt_1().child(
                    deferred(
                        anchored().snap_to_window_with_margin(px(8.)).child(
                            v_flex()
                                .id("call-soundboard-popover")
                                .track_focus(&self.focus)
                                .on_key_down(cx.listener(
                                    |this, event: &gpui::KeyDownEvent, _, cx| {
                                        if event.keystroke.key == "escape" {
                                            this.close(cx);
                                            cx.stop_propagation();
                                        }
                                    },
                                ))
                                .occlude()
                                .w(px(340.))
                                .gap_2()
                                .p_2()
                                .rounded_lg()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.popover)
                                .text_color(theme.foreground)
                                .shadow_lg()
                                .children(message.map(|message| {
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(message)
                                }))
                                .children(self.error.as_ref().map(|error| {
                                    div()
                                        .text_sm()
                                        .text_color(theme.danger)
                                        .child(error.clone())
                                }))
                                .child(
                                    div()
                                        .id("call-soundboard-scroll")
                                        .max_h(px(220.))
                                        .overflow_y_scroll()
                                        .child(h_flex().flex_wrap().gap_2().children(tiles)),
                                ),
                        ),
                    )
                    .with_priority(1),
                ),
            )
        })
    }
}
