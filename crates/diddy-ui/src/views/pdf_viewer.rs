//! PDF overlay of "Open File" (#271): one page at a time on a panel over the
//! whole window, with zoom, previous and next page, "Jump To Page" behind the
//! page counter (#600), and "Download". The page
//! is rendered by `pdf_render` on a background thread at the size the zoom and
//! the display ask for; the rules are in `pdf_model`. Closes on Escape or a
//! click next to the panel.

use std::sync::Arc;

use diddy_core::{FetchFormat, MediaContent};
use gpui::prelude::*;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, ImageSource, KeyDownEvent,
    MouseButton, Point, RenderImage, ScrollHandle, SharedString, Subscription, Window, div, hsla,
    px, relative,
};
use image::{Frame, RgbaImage};

use crate::components::{Button, InputEvent, Spinner, TextInput, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_cache::{self, SaveState};
use crate::pdf_model::{
    MAX_PDF_BYTES, ZOOM_DEFAULT, drawn_size, jump_target, page_label, page_scale, pdf_too_big,
    step_page, zoom_in, zoom_label, zoom_out,
};
use crate::pdf_render::PdfDocument;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs, img, radius};

pub enum PdfViewerEvent {
    Closed,
}

enum Load {
    Loading,
    Ready { doc: Arc<PdfDocument> },
    Failed(SharedString),
}

/// What a rendered page was rendered for. A new key means the picture on
/// screen is out of date.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PageKey {
    page: usize,
    zoom: f32,
    fit_width: f32,
    device_scale: f32,
}

struct Shown {
    image: Arc<RenderImage>,
    /// The size to draw it at, in logical pixels.
    size: (f32, f32),
}

pub struct PdfViewer {
    media: MediaContent,
    focus: FocusHandle,
    scroll: ScrollHandle,
    load: Load,
    page: usize,
    zoom: f32,
    /// The picture on screen; it stays until the next one is there.
    shown: Option<Shown>,
    /// The picture being rendered, if any.
    requested: Option<PageKey>,
    /// Whether a background page rasterization is currently running.
    rendering: bool,
    /// The newest target requested while another rasterization was in flight.
    pending: Option<PageKey>,
    /// The error of rendering a page.
    page_error: Option<SharedString>,
    /// The page number field of "Jump To Page", while it is open.
    jump: Option<(Entity<TextInput>, Subscription)>,
}

impl EventEmitter<PdfViewerEvent> for PdfViewer {}

impl Focusable for PdfViewer {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PdfViewer {
    pub fn new(media: MediaContent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let load = if pdf_too_big(media.size) {
            Load::Failed(too_big_message().into())
        } else {
            Load::Loading
        };
        cx.on_release(|this, cx| {
            if let Some(shown) = this.shown.take() {
                cx.drop_image(shown.image, None);
            }
        })
        .detach();
        let mut this = Self {
            media,
            focus,
            scroll: ScrollHandle::new(),
            load,
            page: 0,
            zoom: ZOOM_DEFAULT,
            shown: None,
            requested: None,
            rendering: false,
            pending: None,
            page_error: None,
            jump: None,
        };
        if matches!(this.load, Load::Loading) {
            this.fetch(cx);
        }
        this
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let core = AppState::global(cx).read(cx).core().clone();
        let request = core.fetch_media_source(self.media.source.clone(), FetchFormat::File);
        cx.spawn(async move |this, cx| {
            let result = match request.await {
                Ok(bytes) if bytes.len() as u64 > MAX_PDF_BYTES => Err(too_big_message()),
                Ok(bytes) => {
                    let opened = cx
                        .background_spawn(async move { PdfDocument::open(bytes).map(Arc::new) })
                        .await;
                    match opened {
                        Ok(doc) => Ok(doc),
                        Err(error) => Err(error.message().to_owned()),
                    }
                }
                Err(err) => Err(diddy_i18n::t!(
                    "The file could not be loaded: {{error}}",
                    error = format!("{:#}", err)
                )),
            };
            this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(doc) => Load::Ready { doc },
                    Err(message) => Load::Failed(message.into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(PdfViewerEvent::Closed);
    }

    fn page_count(&self) -> usize {
        match &self.load {
            Load::Ready { doc } => doc.info().page_sizes.len(),
            _ => 0,
        }
    }

    fn go_to(&mut self, delta: isize, cx: &mut Context<Self>) {
        let page = step_page(self.page, self.page_count(), delta);
        self.set_page(page, cx);
    }

    fn set_page(&mut self, page: usize, cx: &mut Context<Self>) {
        if page != self.page {
            self.page = page;
            // The next page starts at its top.
            self.scroll.set_offset(Point::default());
            cx.notify();
        }
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if (zoom - self.zoom).abs() > f32::EPSILON {
            self.zoom = zoom;
            cx.notify();
        }
    }

    /// Opens "Jump To Page" with the current page in the field, selected so
    /// typing replaces it.
    fn open_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.jump.is_some() {
            return;
        }
        let current = (self.page + 1).to_string();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).default_value(current.clone());
            input.select_range(0..current.len(), window, cx);
            input
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_jump(window, cx);
                }
            });
        input.focus_handle(cx).focus(window, cx);
        self.jump = Some((input, subscription));
        cx.notify();
    }

    fn close_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.jump.take().is_some() {
            // Back to the arrow keys of the viewer.
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    /// "Jump To Page": goes to the typed page, kept inside the document. A
    /// field without a number stays open.
    fn submit_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = &self.jump else {
            return;
        };
        let Some(page) = jump_target(input.read(cx).value(), self.page_count()) else {
            return;
        };
        self.set_page(page, cx);
        self.close_jump(window, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // While the page number field is open, keys edit it; Escape closes
        // only the field.
        if self.jump.is_some() {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                self.close_jump(window, cx);
            }
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.close(cx),
            "left" | "pageup" => self.go_to(-1, cx),
            "right" | "pagedown" => self.go_to(1, cx),
            "home" => self.set_page(0, cx),
            "end" => {
                let last = self.page_count().saturating_sub(1);
                self.set_page(last, cx);
            }
            "+" | "=" => self.set_zoom(zoom_in(self.zoom), cx),
            "-" => self.set_zoom(zoom_out(self.zoom), cx),
            "0" => self.set_zoom(ZOOM_DEFAULT, cx),
            _ => {}
        }
    }

    /// Renders the page the state asks for if the picture on screen is not it.
    fn ensure_page(&mut self, key: PageKey, cx: &mut Context<Self>) {
        if !matches!(self.load, Load::Ready { .. }) || self.requested == Some(key) {
            return;
        }
        self.requested = Some(key);
        if self.rendering {
            // Coalesce rapid zoom/page changes into one follow-up render.
            self.pending = Some(key);
            return;
        }
        self.start_render(key, cx);
    }

    fn start_render(&mut self, key: PageKey, cx: &mut Context<Self>) {
        let Load::Ready { doc } = &self.load else {
            return;
        };
        let Some(&(width, height)) = doc.info().page_sizes.get(key.page) else {
            return;
        };
        self.rendering = true;
        self.page_error = None;
        let scale = page_scale(width, height, key.fit_width, key.zoom, key.device_scale);
        let doc = doc.clone();
        cx.spawn(async move |this, cx| {
            let rendered = cx
                .background_spawn(async move { doc.render_page(key.page, scale.scale) })
                .await;
            this.update(cx, |this, cx| {
                this.rendering = false;
                if let Some(next) = this.pending.take()
                    && next != key
                {
                    this.start_render(next, cx);
                    return;
                }
                // Another page or zoom was asked for meanwhile.
                if this.requested != Some(key) {
                    return;
                }
                match rendered {
                    Ok(page) => {
                        let size = drawn_size((page.width, page.height), key.device_scale);
                        match RgbaImage::from_raw(page.width, page.height, page.bgra) {
                            Some(buffer) => {
                                let next = Shown {
                                    image: Arc::new(RenderImage::new(vec![Frame::new(buffer)])),
                                    size,
                                };
                                if let Some(old) = this.shown.replace(next) {
                                    cx.drop_image(old.image, None);
                                }
                            }
                            None => {
                                this.page_error =
                                    Some(diddy_i18n::t!("This page could not be drawn.").into());
                            }
                        }
                    }
                    Err(error) => this.page_error = Some(error.message().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn too_big_message() -> String {
    diddy_i18n::t!(
        "This file is too big to open here (more than {{mib}} MiB). Download it instead.",
        mib = MAX_PDF_BYTES / (1024 * 1024)
    )
}

impl Render for PdfViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 48.).clamp(280., 1100.);
        let height = (f32::from(viewport.height) * 0.94).max(240.);
        // The page's room: the panel less the padding around the page.
        let fit_width = width - 48.;
        self.ensure_page(
            PageKey {
                page: self.page,
                zoom: self.zoom,
                fit_width,
                device_scale: window.scale_factor().max(1.),
            },
            cx,
        );

        let state = media_cache::save_state(&self.media.source, cx);
        let saving = matches!(state, Some(SaveState::Saving));
        let status = match &state {
            Some(SaveState::Saving) => {
                Some((diddy_i18n::t!("Saving…").to_owned(), theme.muted_foreground))
            }
            Some(SaveState::Saved(path)) => Some((
                diddy_i18n::t!("Saved to {{path}}", path = path.display()),
                theme.success,
            )),
            Some(SaveState::Failed(error)) => Some((
                diddy_i18n::t!("Could not save: {{error}}", error = error),
                theme.danger,
            )),
            None => None,
        };
        let media = self.media.clone();
        let ready = matches!(self.load, Load::Ready { .. });
        let count = self.page_count();
        let jump = self.jump.as_ref().map(|(input, _)| input.clone());

        let body = match &self.load {
            Load::Loading => h_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            Load::Failed(message) => div()
                .flex_1()
                .p_6()
                .text_color(theme.danger)
                .child(message.clone())
                .into_any_element(),
            Load::Ready { .. } => {
                let page: gpui::AnyElement = match (&self.shown, &self.page_error) {
                    (_, Some(error)) => div()
                        .p_6()
                        .text_color(theme.danger)
                        .child(error.clone())
                        .into_any_element(),
                    (Some(shown), None) => div()
                        .flex_none()
                        .w(px(shown.size.0))
                        .h(px(shown.size.1))
                        .border_1()
                        .border_color(theme.card_line)
                        .shadow_md()
                        .child(img(ImageSource::Render(shown.image.clone())).size_full())
                        .into_any_element(),
                    (None, None) => h_flex().p_6().child(Spinner::new()).into_any_element(),
                };
                div()
                    .id("pdf-viewer-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .bg(theme.window)
                    .child(
                        div()
                            .min_w_full()
                            .flex()
                            .justify_center()
                            .p(px(24.))
                            .child(page),
                    )
                    .into_any_element()
            }
        };

        let round_button = |id: &'static str, glyph: Icon, label: &'static str| {
            div()
                .id(id)
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(|el| el.bg(theme.ghost_hover))
                .child(icon(glyph, px(16.)))
                .tooltip(move |_, cx| Tooltip::text(label, cx))
        };

        div()
            .id("pdf-viewer")
            .track_focus(&self.focus)
            .key_context("PdfViewer")
            .on_key_down(cx.listener(Self::on_key))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.55))
            .occlude()
            // A click on the dark area around the panel closes the viewer.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close(cx)),
            )
            .child(
                v_flex()
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(16.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.card_line)
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .h(px(52.))
                            .flex_none()
                            .px(px(8.))
                            .gap(px(8.))
                            .border_b_1()
                            .border_color(theme.card_line)
                            .child(
                                div()
                                    .id("pdf-viewer-close")
                                    .size(px(36.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|el| el.bg(theme.ghost_hover))
                                    .child(icon(Icon::ArrowLeft, px(20.)))
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(fs(14.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(self.media.filename.clone()),
                                    )
                                    .children(status.map(|(text, color)| {
                                        div().truncate().text_xs().text_color(color).child(text)
                                    })),
                            )
                            .children(ready.then(|| {
                                h_flex()
                                    .flex_none()
                                    .gap(px(4.))
                                    .items_center()
                                    .child(
                                        round_button(
                                            "pdf-zoom-out",
                                            Icon::Minus,
                                            diddy_i18n::t!("Zoom out"),
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.set_zoom(zoom_out(this.zoom), cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        Button::new("pdf-zoom-reset", zoom_label(self.zoom))
                                            .ghost()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.set_zoom(
                                                    if (this.zoom - ZOOM_DEFAULT).abs() < 0.001 {
                                                        2.
                                                    } else {
                                                        ZOOM_DEFAULT
                                                    },
                                                    cx,
                                                )
                                            })),
                                    )
                                    .child(
                                        round_button(
                                            "pdf-zoom-in",
                                            Icon::Plus,
                                            diddy_i18n::t!("Zoom in"),
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.set_zoom(zoom_in(this.zoom), cx)
                                            }),
                                        ),
                                    )
                            }))
                            .child(
                                Button::new("pdf-viewer-save", diddy_i18n::t!("Download"))
                                    .ghost()
                                    .disabled(saving)
                                    .on_click(move |_, _, cx| media_cache::save(&media, cx)),
                            ),
                    )
                    .child(body)
                    .children(ready.then(|| {
                        h_flex()
                            .relative()
                            .h(px(48.))
                            .flex_none()
                            .px(px(8.))
                            .gap(px(8.))
                            .justify_center()
                            .items_center()
                            .border_t_1()
                            .border_color(theme.card_line)
                            .child(
                                Button::new("pdf-previous", diddy_i18n::t!("Previous"))
                                    .ghost()
                                    .disabled(self.page == 0)
                                    .on_click(cx.listener(|this, _, _, cx| this.go_to(-1, cx))),
                            )
                            .child(
                                h_flex().flex_1().justify_center().child(
                                    Button::new("pdf-page-counter", page_label(self.page, count))
                                        .soft()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_jump(window, cx)
                                        })),
                                ),
                            )
                            .child(
                                Button::new("pdf-next", diddy_i18n::t!("Next"))
                                    .ghost()
                                    .disabled(self.page + 1 >= count)
                                    .on_click(cx.listener(|this, _, _, cx| this.go_to(1, cx))),
                            )
                            .children(jump.map(|input| {
                                h_flex()
                                    .absolute()
                                    .bottom(relative(1.))
                                    .left_0()
                                    .right_0()
                                    .mb(px(4.))
                                    .justify_center()
                                    .child(
                                        v_flex()
                                            .id("pdf-jump")
                                            .occlude()
                                            .on_mouse_down_out(cx.listener(
                                                |this, _, window, cx| this.close_jump(window, cx),
                                            ))
                                            .w(px(180.))
                                            .p(px(8.))
                                            .gap(px(8.))
                                            .rounded(radius::PANEL)
                                            .bg(theme.background)
                                            .border_1()
                                            .border_color(theme.border)
                                            .shadow(vec![gpui::BoxShadow {
                                                color: theme.shadow,
                                                offset: gpui::point(px(0.), px(4.)),
                                                blur_radius: px(16.),
                                                spread_radius: px(0.),
                                                inset: false,
                                            }])
                                            .child(input)
                                            .child(
                                                Button::new(
                                                    "pdf-jump-submit",
                                                    diddy_i18n::t!("Jump To Page"),
                                                )
                                                .primary()
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.submit_jump(window, cx)
                                                })),
                                            ),
                                    )
                            }))
                    })),
            )
    }
}
