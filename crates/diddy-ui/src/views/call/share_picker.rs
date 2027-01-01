//! "Choose what to share": the screens and windows of a computer, where the system does not have
//! the user choose itself (see `Core::call_share_choices`).

use std::collections::HashMap;
use std::sync::Arc;

use diddy_core::{ShareSource, VideoFrame};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, Global, ImageSource, ObjectFit, RenderImage,
    SharedString, Stateful, Task, Window, div, px, rgb, white,
};
use image::{Frame, RgbaImage};

use super::widgets::choice_row;
use super::{command_room, report, run_command};
use crate::call_state::{self, ShareEntries, ShareEntry};
use crate::components::{Button, Modal, Spinner, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, img, radius};

const TILE_WIDTH: f32 = 232.;
/// The list of windows scrolls beyond this.
const WINDOWS_HEIGHT: f32 = 280.;

/// How far choosing has got. There is one at a time, here and not in the call view, as the button
/// is in the sidebar too, while another room is open.
#[derive(Default)]
enum Picking {
    #[default]
    Idle,
    /// The screens and windows are being listed.
    Listing,
    Open(Entity<SharePicker>),
}

impl Global for Picking {}

/// The picker, while it is open.
pub(in crate::views) fn share_picker(cx: &App) -> Option<AnyElement> {
    match cx.try_global::<Picking>()? {
        Picking::Open(picker) => Some(picker.clone().into_any_element()),
        Picking::Idle | Picking::Listing => None,
    }
}

/// Has the user choose a screen or a window and shares it. Where the system asks by itself, the
/// share starts at once.
pub(super) fn choose(state: &Entity<AppState>, cx: &mut App) {
    if !matches!(cx.default_global::<Picking>(), Picking::Idle) {
        return;
    }
    cx.set_global(Picking::Listing);
    let room_id = command_room(state.read(cx));
    let choices = state.read(cx).core().call_share_choices();
    let state = state.clone();
    cx.spawn(async move |cx| {
        let choices = choices.await;
        cx.update(|cx| listed(state, room_id, choices, cx));
    })
    .detach();
}

fn listed(
    state: Entity<AppState>,
    room_id: String,
    choices: anyhow::Result<Option<Vec<ShareSource>>>,
    cx: &mut App,
) {
    cx.set_global(Picking::Idle);
    // The call may be over by now, or a command may have started a share.
    if call_state::picker_closes(state.read(cx).calls.session.as_ref(), &room_id) {
        return;
    }
    match choices {
        Ok(Some(sources)) => {
            let picker = cx.new(|cx| SharePicker::new(state.clone(), room_id, sources, cx));
            cx.set_global(Picking::Open(picker));
            // The workspace draws the picker.
            state.update(cx, |_, cx| cx.notify());
        }
        Ok(None) => run_command(&state, cx, |core| core.start_call_screen_share(None)),
        Err(err) => {
            tracing::warn!("call command failed: {err:#}");
            let message = call_state::error_text(&err);
            state.update(cx, |state, cx| {
                state.calls.fail(&room_id, message);
                cx.notify();
            });
        }
    }
}

struct SharePicker {
    state: Entity<AppState>,
    /// The room of the call the share is for.
    room_id: String,
    entries: ShareEntries,
    /// A picture of each screen that gave one, by its ID.
    previews: HashMap<u64, Arc<RenderImage>>,
    /// What was clicked, while its share starts.
    starting: Option<ShareSource>,
    /// Why the last click did not work.
    error: Option<SharedString>,
    /// Takes the pictures one after another.
    taking: Option<Task<()>>,
}

impl SharePicker {
    fn new(
        state: Entity<AppState>,
        room_id: String,
        sources: Vec<ShareSource>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&state, |this, state, cx| {
            let session = state.read(cx).calls.session.as_ref();
            if call_state::picker_closes(session, &this.room_id) {
                this.close(cx);
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            for (_, image) in this.previews.drain() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        let mut picker = Self {
            state,
            room_id,
            entries: call_state::share_entries(sources),
            previews: HashMap::new(),
            starting: None,
            error: None,
            taking: None,
        };
        picker.take_previews(cx);
        picker
    }

    fn take_previews(&mut self, cx: &mut Context<Self>) {
        // One screen has nothing to be told apart from.
        if self.entries.screens.len() < 2 {
            return;
        }
        let core = self.state.read(cx).core().clone();
        let screens: Vec<_> = self
            .entries
            .screens
            .iter()
            .map(|screen| screen.source.clone())
            .collect();
        self.taking = Some(cx.spawn(async move |this, cx| {
            for screen in screens {
                let id = screen.id;
                let Ok(Some(picture)) = core.call_share_preview(screen).await else {
                    continue;
                };
                if this
                    .update(cx, |this, cx| this.show(id, picture, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn show(&mut self, screen: u64, picture: VideoFrame, cx: &mut Context<Self>) {
        // `VideoFrame` holds BGRA, which is what GPUI paints.
        let Some(buffer) = RgbaImage::from_raw(picture.width, picture.height, picture.bgra) else {
            return;
        };
        let image = Arc::new(RenderImage::new(vec![Frame::new(buffer)]));
        if let Some(old) = self.previews.insert(screen, image) {
            cx.drop_image(old, None);
        }
        cx.notify();
    }

    fn share(&mut self, source: ShareSource, cx: &mut Context<Self>) {
        if self.starting.is_some() {
            return;
        }
        self.starting = Some(source.clone());
        self.error = None;
        cx.notify();
        let started = report(
            self.state
                .read(cx)
                .core()
                .start_call_screen_share(Some(source)),
        );
        // Not dropped with the picker: the share goes on starting when that is closed.
        cx.spawn(async move |this, cx| {
            let failed = started.await;
            // The picker is gone once the user cancelled or the call ended, and there is nobody
            // left to tell.
            this.update(cx, |this, cx| match failed {
                None => this.close(cx),
                Some((message, _)) => {
                    this.starting = None;
                    this.error = Some(message.into());
                    this.list_again(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// What there is to choose from may have changed, such as by a window that is gone.
    fn list_again(&mut self, cx: &mut Context<Self>) {
        let choices = self.state.read(cx).core().call_share_choices();
        cx.spawn(async move |this, cx| {
            let Ok(Some(sources)) = choices.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.entries = call_state::share_entries(sources);
                this.take_previews(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// "Cancel", the close button and Escape.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        // A share that is starting would otherwise come up although it was just cancelled.
        if self.starting.is_some() {
            run_command(&self.state, cx, |core| core.stop_call_screen_share());
        }
        self.close(cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        let me = cx.entity();
        if matches!(cx.default_global::<Picking>(), Picking::Open(open) if *open == me) {
            cx.set_global(Picking::Idle);
            self.state.update(cx, |_, cx| cx.notify());
        }
    }

    fn screen_tile(&self, ix: usize, screen: &ShareEntry, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let source = screen.source.clone();
        let chosen = self.starting.as_ref() == Some(&source);
        let picture = match self.previews.get(&source.id) {
            Some(image) => img(ImageSource::Render(image.clone()))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => icon(Icon::ScreenShare, px(32.))
                .color(white().opacity(0.6))
                .into_any_element(),
        };
        let hover = theme.list_hover;
        let tile = v_flex()
            .id(("share-screen", ix))
            .flex_none()
            .w(px(TILE_WIDTH))
            .gap(px(4.))
            .p(px(4.))
            .rounded(radius::ROW);
        focus::control(tile, &theme)
            .cursor_pointer()
            .hover(move |el| el.bg(hover))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px((TILE_WIDTH - 8.) * 9. / 16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .rounded(radius::SMALL)
                    .bg(rgb(0x161616))
                    .child(picture)
                    .children(chosen.then(|| {
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(gpui::black().opacity(0.5))
                            .child(Spinner::new().size(px(24.)).color(white()))
                    })),
            )
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_center()
                    .text_size(fs(font_size::BODY))
                    .child(screen.name.clone()),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.share(source.clone(), cx)))
    }

    fn window_row(&self, ix: usize, window: &ShareEntry, cx: &mut Context<Self>) -> Stateful<Div> {
        let source = window.source.clone();
        let chosen = self.starting.as_ref() == Some(&source);
        choice_row(("share-window", ix), window.name.clone(), false, cx)
            .flex_none()
            .children(chosen.then(|| Spinner::new().size(px(16.))))
            .on_click(cx.listener(move |this, _, _, cx| this.share(source.clone(), cx)))
    }
}

impl Render for SharePicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screens: Vec<_> = self
            .entries
            .screens
            .iter()
            .enumerate()
            .map(|(ix, screen)| self.screen_tile(ix, screen, cx))
            .collect();
        let windows: Vec<_> = self
            .entries
            .windows
            .iter()
            .enumerate()
            .map(|(ix, window)| self.window_row(ix, window, cx))
            .collect();
        let windows = (!windows.is_empty()).then(|| {
            v_flex()
                .gap(px(4.))
                .child(
                    div()
                        .px(px(8.))
                        .text_size(fs(font_size::BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(diddy_i18n::tc!("share picker", "Windows")),
                )
                .child(
                    v_flex()
                        .id("share-windows")
                        .max_h(px(WINDOWS_HEIGHT))
                        .overflow_y_scroll()
                        .children(windows),
                )
        });
        Modal::new("share-picker", diddy_i18n::t!("Choose what to share"))
            .width(px(520.))
            .error(self.error.clone())
            .on_close(cx.listener(|this, _, _, cx| this.cancel(cx)))
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.))
                    .children(screens),
            )
            .children(windows)
            .dismiss_button(
                Button::new("share-picker-cancel", diddy_i18n::t!("Cancel"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
    }
}
