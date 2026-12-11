//! Full-size picture overlay: opens over the whole window, fits the picture
//! to it, switches to 100 % on request, saves it, and closes on Escape.

use std::sync::Arc;

use crate::theme::img;
use diddy_core::{FetchFormat, MediaContent};
use gpui::prelude::*;
use gpui::{
    Context, EventEmitter, FocusHandle, Focusable, FontWeight, Image, ImageSource, KeyDownEvent,
    MouseButton, ObjectFit, Window, div, hsla, px,
};

use crate::components::{Button, Spinner, h_flex, v_flex};
use crate::media_cache::{self, SaveState};
use crate::media_model::{detail_line, fit_within};
use crate::theme::ActiveTheme as _;

pub enum ViewerEvent {
    Closed,
}

/// Height of the top bar and the empty space around the picture.
const BAR_HEIGHT: f32 = 52.;
const MARGIN: f32 = 24.;

pub struct ImageViewer {
    media: MediaContent,
    focus: FocusHandle,
    /// Show the picture at its real size (scrollable) instead of fitted.
    actual_size: bool,
}

impl EventEmitter<ViewerEvent> for ImageViewer {}

impl Focusable for ImageViewer {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ImageViewer {
    pub fn new(media: MediaContent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            media,
            focus,
            actual_size: false,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(ViewerEvent::Closed);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.close(cx),
            "1" | "0" | "space" => {
                self.actual_size = !self.actual_size;
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let full = media_cache::image(&self.media.source, FetchFormat::File, cx);
        // Until the original arrives, the inline preview is better than nothing.
        let shown = full.clone().or_else(|| {
            let preview = self.media.preview.as_ref()?;
            media_cache::image(&preview.source, preview.format, cx)
        });
        let failed =
            full.is_none() && media_cache::failed(&self.media.source, FetchFormat::File, cx);
        let loading = full.is_none() && !failed;

        // The original's size in image pixels: decoded, else as the sender
        // declared it (so the box does not jump when it arrives), else that of
        // the preview.
        let mut pixels_of = |image: Option<Arc<Image>>, cx: &mut Context<Self>| {
            let size = image?.use_render_image(window, cx)?.size(0);
            Some((size.width.0 as f32, size.height.0 as f32))
        };
        let declared = match (self.media.width, self.media.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w as f32, h as f32)),
            _ => None,
        };
        let pixels = pixels_of(full, cx)
            .or(declared)
            .or_else(|| pixels_of(shown.clone(), cx));
        let scale = window.scale_factor();
        let natural = pixels.map(|(w, h)| (w / scale, h / scale));
        let viewport = window.viewport_size();
        let available = (
            f32::from(viewport.width) - 2. * MARGIN,
            f32::from(viewport.height) - BAR_HEIGHT - 2. * MARGIN,
        );
        let fitted = natural.map(|natural| fit_within(natural, available));
        let can_toggle = natural.is_some_and(|n| fitted.is_some_and(|f| f != n));
        let showing_actual = self.actual_size && can_toggle;

        let state = media_cache::save_state(&self.media.source, cx);
        let status = match &state {
            Some(SaveState::Saving) => Some(("Saving…".to_owned(), theme.muted_foreground)),
            Some(SaveState::Saved(path)) => {
                Some((format!("Saved to {}", path.display()), theme.success))
            }
            Some(SaveState::Failed(error)) => {
                Some((format!("Could not save: {error}"), theme.danger))
            }
            None => None,
        };
        let media = self.media.clone();
        let detail = detail_line(&self.media);

        let picture = shown.map(|image| {
            let (width, height) = if showing_actual {
                natural.unwrap_or((0., 0.))
            } else {
                fitted.unwrap_or((available.0, available.1))
            };
            img(ImageSource::from(image))
                .w(px(width))
                .h(px(height))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                // GPUI only animates a GIF or WebP that has an id.
                .id("viewer-picture")
        });

        let bar_text = hsla(0., 0., 1., 0.92);
        v_flex()
            .id("image-viewer")
            .track_focus(&self.focus)
            .key_context("ImageViewer")
            .on_key_down(cx.listener(Self::on_key))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(hsla(0., 0., 0., 0.88))
            .text_color(bar_text)
            .occlude()
            .child(
                h_flex()
                    .h(px(BAR_HEIGHT))
                    .flex_none()
                    .px_4()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(self.media.filename.clone()),
                            )
                            .child(div().text_xs().text_color(hsla(0., 0., 1., 0.6)).child(
                                match status {
                                    Some((text, _)) => text,
                                    None => detail,
                                },
                            )),
                    )
                    .when(can_toggle, |bar| {
                        bar.child(
                            Button::new("viewer-zoom", if showing_actual { "Fit" } else { "100%" })
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.actual_size = !this.actual_size;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("viewer-save", "Save")
                            .ghost()
                            .disabled(matches!(state, Some(SaveState::Saving)))
                            .on_click(move |_, _, cx| media_cache::save(&media, cx)),
                    )
                    .child(
                        Button::new("viewer-close", "Close")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(
                // A click on the dark area around the picture closes the viewer.
                div()
                    .id("viewer-stage")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .when(showing_actual, |el| el.overflow_scroll())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.close(cx)),
                    )
                    .children(picture.map(|picture| {
                        // Clicking the picture itself must not close the viewer.
                        div()
                            // Centres like `justify_center`, but a picture
                            // larger than the window can still be scrolled to
                            // its top left corner.
                            .m_auto()
                            .flex_none()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(picture)
                    }))
                    .when(loading, |el| {
                        el.child(div().absolute().bottom_4().child(Spinner::new()))
                    })
                    .when(failed, |el| {
                        el.child(
                            div()
                                .absolute()
                                .bottom_4()
                                .child("Could not load the full picture."),
                        )
                    }),
            )
    }
}
