//! Full-size picture overlay, laid out like the previous client's: a round close
//! button and the file name on top, the picture fitted in the middle, and a
//! floating pill with zoom out, the zoom chip, zoom in and download at the
//! bottom. A zoomed picture can be dragged. Escape closes it.

use std::sync::Arc;

use crate::theme::img;
use diddy_core::{FetchFormat, MediaContent};
use gpui::prelude::*;
use gpui::{
    Context, CursorStyle, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, Image,
    ImageSource, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point,
    Stateful, Window, div, hsla, px,
};

use crate::components::{Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_cache::{self, SaveState};
use crate::media_model::{
    fit_within, is_fitted, pan_by, picture_origin, step_zoom, toggle_zoom, zoom_label,
};
use crate::theme::ActiveTheme as _;

pub enum ViewerEvent {
    Closed,
}

/// Space kept free around the picture: the title on top, the control pill below.
const TOP: f32 = 56.;
const BOTTOM: f32 = 76.;
const SIDE: f32 = 24.;
/// The viewer is always dark, in both themes.
const ON_DARK: Hsla = hsla(0., 0., 1., 0.92);
const ON_DARK_SOFT: Hsla = hsla(0., 0., 1., 0.62);

pub struct ImageViewer {
    media: MediaContent,
    focus: FocusHandle,
    /// Zoom relative to the fitted picture: 1 is "fit".
    zoom: f32,
    /// How far a zoomed picture was dragged from the centre.
    pan: (f32, f32),
    /// Where the mouse was while the picture is being dragged.
    drag: Option<Point<Pixels>>,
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
            zoom: 1.,
            pan: (0., 0.),
            drag: None,
        }
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.zoom = zoom;
        if is_fitted(zoom) {
            self.pan = (0., 0.);
        }
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(ViewerEvent::Closed);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.close(cx),
            "1" | "space" => self.set_zoom(toggle_zoom(self.zoom), cx),
            "0" => self.set_zoom(1., cx),
            "+" | "=" => self.set_zoom(step_zoom(self.zoom, 1), cx),
            "-" => self.set_zoom(step_zoom(self.zoom, -1), cx),
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let delta = (
            f32::from(event.position.x - last.x),
            f32::from(event.position.y - last.y),
        );
        self.pan = pan_by(self.pan, delta, self.zoom);
        self.drag = Some(event.position);
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }
}

/// A round 32 px icon button on the dark material.
fn control(id: &'static str, glyph: Icon, active: bool) -> Stateful<gpui::Div> {
    round_button(id, glyph)
        .when(active, |el| el.bg(hsla(0., 0., 1., 0.14)))
        .hover(|el| el.bg(hsla(0., 0., 1., 0.14)))
}

/// [`control`] without a hover style, which GPUI lets an element have only
/// once.
fn round_button(id: &'static str, glyph: Icon) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(ON_DARK)
        .cursor_pointer()
        .child(icon(glyph, px(16.)))
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let view = Some(cx.entity_id());
        let full = media_cache::image(&self.media.source, FetchFormat::File, view, cx);
        // Until the original arrives, the inline preview is better than nothing.
        let shown = full.clone().or_else(|| {
            let preview = self.media.preview.as_ref()?;
            media_cache::preview(&preview.source, preview.format, view, cx)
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
        let area = (
            f32::from(viewport.width) - 2. * SIDE,
            f32::from(viewport.height) - TOP - BOTTOM,
        );
        // Fitted like the previous client's `max-width/height: 100%`, then
        // scaled by the zoom.
        let fitted = natural.map_or(area, |natural| fit_within(natural, area));
        let size = (fitted.0 * self.zoom, fitted.1 * self.zoom);
        let (left, top) = picture_origin((SIDE, TOP), area, size, self.pan);
        let fitted_zoom = is_fitted(self.zoom);

        let state = media_cache::save_state(&self.media.source, cx);
        let status = match &state {
            Some(SaveState::Saving) => Some(("Saving…".to_owned(), ON_DARK_SOFT)),
            Some(SaveState::Saved(path)) => {
                Some((format!("Saved to {}", path.display()), theme.success))
            }
            Some(SaveState::Failed(error)) => {
                Some((format!("Could not save: {error}"), theme.danger))
            }
            None => None,
        };
        let media = self.media.clone();
        let saving = matches!(state, Some(SaveState::Saving));
        let dragging = self.drag.is_some();

        let picture = shown.map(|image| {
            img(ImageSource::from(image))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .rounded(px(6.))
                // GPUI only animates a GIF or WebP that has an id.
                .id("viewer-picture")
        });

        v_flex()
            .id("image-viewer")
            .track_focus(&self.focus)
            .key_context("ImageViewer")
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
            .bg(hsla(0., 0., 0.05, 0.86))
            .text_color(ON_DARK)
            .occlude()
            .child(
                // A click on the dark area around a fitted picture closes the
                // viewer.
                div()
                    .id("viewer-stage")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if is_fitted(this.zoom) {
                                this.close(cx);
                            }
                        }),
                    ),
            )
            .children(picture.map(|picture| {
                div()
                    .id("viewer-picture-box")
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(size.0))
                    .h(px(size.1))
                    .when(!fitted_zoom, |el| {
                        el.cursor(if dragging {
                            CursorStyle::ClosedHand
                        } else {
                            CursorStyle::OpenHand
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                            // Clicking the picture itself must not close the viewer.
                            cx.stop_propagation();
                            if !is_fitted(this.zoom) {
                                this.drag = Some(event.position);
                                cx.notify();
                            }
                        }),
                    )
                    .child(picture)
            }))
            .when(loading, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(BOTTOM + 8.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(Spinner::new()),
                )
            })
            .when(failed, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(BOTTOM + 8.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child("Could not load the full picture."),
                )
            })
            .child(
                // The title fades in over the picture; it must not block clicks.
                h_flex()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .px_4()
                    .py_3()
                    .gap_3()
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(hsla(0., 0., 0., 0.45), 0.),
                        gpui::linear_color_stop(hsla(0., 0., 0., 0.), 1.),
                    ))
                    .child(
                        round_button("viewer-close", Icon::Cross)
                            .size(px(36.))
                            .bg(hsla(0., 0., 0.12, 0.6))
                            .hover(|el| el.bg(hsla(0., 0., 0.24, 0.8)))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(self.media.filename.clone()),
                            )
                            .children(status.map(|(text, color)| {
                                div().text_xs().text_color(color).child(text)
                            })),
                    ),
            )
            .child(
                h_flex()
                    .absolute()
                    .bottom(px(20.))
                    .left_0()
                    .right_0()
                    .justify_center()
                    .child(
                        h_flex()
                            .p(px(4.))
                            .gap(px(2.))
                            .rounded_full()
                            .bg(hsla(0., 0., 0.12, 0.72))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.1))
                            .shadow_lg()
                            // Not the dark area: a click here must not close the viewer.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                control("viewer-zoom-out", Icon::Minus, self.zoom < 1.).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.set_zoom(step_zoom(this.zoom, -1), cx)
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .id("viewer-zoom-label")
                                    .min_w(px(48.))
                                    .h(px(32.))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ON_DARK_SOFT)
                                    .cursor_pointer()
                                    .hover(|el| el.bg(hsla(0., 0., 1., 0.14)))
                                    .child(zoom_label(self.zoom))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_zoom(toggle_zoom(this.zoom), cx)
                                    })),
                            )
                            .child(
                                control("viewer-zoom-in", Icon::Plus, self.zoom > 1.).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.set_zoom(step_zoom(this.zoom, 1), cx)
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(px(18.))
                                    .mx(px(4.))
                                    .bg(hsla(0., 0., 1., 0.16)),
                            )
                            .child(control("viewer-save", Icon::Download, saving).on_click(
                                move |_, _, cx| {
                                    if !saving {
                                        media_cache::save(&media, cx)
                                    }
                                },
                            )),
                    ),
            )
    }
}
