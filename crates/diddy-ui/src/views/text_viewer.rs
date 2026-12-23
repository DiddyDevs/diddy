//! Text file overlay of "Open File": the file in a monospace column on a panel
//! over the whole window, with "Copy All" and "Download". Opens files up to
//! [`MAX_TEXT_BYTES`], shows the first lines of long ones, and closes on
//! Escape or a click next to the panel.

use std::sync::Arc;

use diddy_core::{FetchFormat, MediaContent};
use gpui::prelude::*;
use gpui::{
    ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    MouseButton, SharedString, Window, div, hsla, px,
};

use crate::assets::MONO_FONT;
use crate::components::{Button, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_cache::{self, SaveState};
use crate::media_model::{MAX_TEXT_BYTES, TextPage, text_page, text_too_big};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs};

pub enum TextViewerEvent {
    Closed,
}

enum Load {
    Loading,
    Ready(Arc<TextPage>),
    Failed(SharedString),
}

pub struct TextViewer {
    media: MediaContent,
    focus: FocusHandle,
    load: Load,
    /// "Copy All" was pressed: the button says "Copied" for a moment.
    copied: bool,
}

impl EventEmitter<TextViewerEvent> for TextViewer {}

impl Focusable for TextViewer {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextViewer {
    pub fn new(media: MediaContent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let load = if text_too_big(media.size) {
            Load::Failed(
                diddy_i18n::t!(
                    "This file is too big to open here (more than {{kib}} KiB). Download it instead.",
                    kib = MAX_TEXT_BYTES / 1024
                )
                .into(),
            )
        } else {
            Load::Loading
        };
        let mut this = Self {
            media,
            focus,
            load,
            copied: false,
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
                Ok(bytes) if bytes.len() as u64 > MAX_TEXT_BYTES => Err(diddy_i18n::t!(
                    "This file is too big to open here (more than {{kib}} KiB). Download it instead.",
                    kib = MAX_TEXT_BYTES / 1024
                )),
                Ok(bytes) => Ok(cx.background_spawn(async move { text_page(&bytes) }).await),
                Err(err) => Err(diddy_i18n::t!(
                "The file could not be loaded: {{error}}",
                error = format!("{:#}", err)
            )),
            };
            this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(page) => Load::Ready(Arc::new(page)),
                    Err(message) => Load::Failed(message.into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(TextViewerEvent::Closed);
    }

    fn copy_all(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(page) = &self.load else {
            return;
        };
        // What is shown; a file cut off at the line limit copies as cut off.
        cx.write_to_clipboard(ClipboardItem::new_string(page.lines.join("\n")));
        self.copied = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            this.update(cx, |this, cx| {
                this.copied = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            self.close(cx);
        }
    }
}

impl Render for TextViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 48.).clamp(280., 960.);
        let height = (f32::from(viewport.height) * 0.9).max(240.);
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
        let ready = matches!(self.load, Load::Ready(_));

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
            Load::Ready(page) => {
                let hidden = page.hidden_lines;
                div()
                    .id("text-viewer-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .p_6()
                            .font_family(MONO_FONT)
                            .text_size(fs(13.))
                            .line_height(fs(20.))
                            .children(page.lines.iter().map(|line| {
                                // An empty line keeps its height.
                                div().min_h(px(20.)).child(if line.is_empty() {
                                    SharedString::from(" ")
                                } else {
                                    SharedString::from(line.clone())
                                })
                            }))
                            .when(hidden > 0, |el| {
                                el.child(
                                    div()
                                        .pt_4()
                                        .font_family(crate::theme::ui_font())
                                        .text_color(theme.muted_foreground)
                                        .child(diddy_i18n::t!(
                                            "{{hidden}} more lines are not shown. Download the file to read them.",
                                            hidden = hidden
                                        )),
                                )
                            }),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("text-viewer")
            .track_focus(&self.focus)
            .key_context("TextViewer")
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
                                    .id("text-viewer-close")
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
                            .child(
                                Button::new(
                                    "text-viewer-copy",
                                    if self.copied {
                                        diddy_i18n::t!("Copied")
                                    } else {
                                        diddy_i18n::t!("Copy All")
                                    },
                                )
                                .ghost()
                                .disabled(!ready)
                                .on_click(cx.listener(|this, _, _, cx| this.copy_all(cx))),
                            )
                            .child(
                                Button::new("text-viewer-save", diddy_i18n::t!("Download"))
                                    .ghost()
                                    .disabled(saving)
                                    .on_click(move |_, _, cx| media_cache::save(&media, cx)),
                            ),
                    )
                    .child(body),
            )
    }
}
