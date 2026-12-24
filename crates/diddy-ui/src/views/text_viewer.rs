//! Text file overlay of "Open File": the file in a monospace column on a panel
//! on a dark stage over the whole window, with "Copy All" and "Download". Opens files up to
//! [`MAX_TEXT_BYTES`], shows the first lines of long ones, and closes on
//! Escape or a click beside the panel.

use std::sync::Arc;

use diddy_core::{FetchFormat, MediaContent};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, MouseButton, SharedString, Window, div, hsla, px,
};

use super::image_viewer::{
    Credit, ON_DARK, STAGE, bar_button, credit_line, credit_parts, save_status, top_bar,
};
use super::phone;
use super::settings::kit;
use crate::assets::MONO_FONT;
use crate::components::{IconButton, IconButtonSize, Spinner, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_cache::{self, SaveState};
use crate::media_model::{MAX_TEXT_BYTES, TextPage, text_page, text_too_big};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs, radius};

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
    /// Who sent the file, when it was opened from a timeline.
    credit: Option<Credit>,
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
            credit: None,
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

    /// Names the sender of the file in the bar.
    pub fn credited(mut self, credit: Option<Credit>) -> Self {
        self.credit = credit;
        self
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
        let state = media_cache::save_state(&self.media.source, cx);
        let saving = matches!(state, Some(SaveState::Saving));
        let status = save_status(&state, &theme);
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
                                div().min_h(fs(20.)).child(if line.is_empty() {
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

        if theme.cell.is_some() {
            return self.on_phone(ready, saving, body, cx);
        }
        let copy = {
            let chip = h_flex()
                .id("text-viewer-copy")
                .flex_none()
                .h(fs(32.))
                .px(px(12.))
                .gap(px(6.))
                .justify_center()
                .rounded_full()
                .text_size(fs(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ON_DARK)
                .when(self.copied, |el| el.child(icon(Icon::Check, px(14.))))
                .child(if self.copied {
                    diddy_i18n::t!("Copied")
                } else {
                    diddy_i18n::t!("Copy All")
                });
            if ready {
                focus::control(chip, &theme)
                    .cursor_pointer()
                    .hover(|el| el.bg(hsla(0., 0., 1., 0.14)))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_all(cx)))
                    .into_any_element()
            } else {
                chip.opacity(0.4).into_any_element()
            }
        };
        let save = bar_button(
            "text-viewer-save",
            Icon::Download,
            diddy_i18n::t!("Download"),
            &theme,
        )
        .on_click(move |_, _, cx| {
            if !saving {
                media_cache::save(&media, cx)
            }
        });
        let close = bar_button(
            "text-viewer-close",
            Icon::Cross,
            diddy_i18n::t!("Close"),
            &theme,
        )
        .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        let (sender, date) = credit_parts(self.credit.as_ref());
        let bar = top_bar(
            self.media.filename.clone(),
            credit_line(sender, date.as_deref(), None),
            status,
            vec![copy, save.into_any_element(), close.into_any_element()],
        );

        let root = v_flex()
            .id("text-viewer")
            .track_focus(&self.focus)
            .key_context("TextViewer")
            .on_key_down(cx.listener(Self::on_key))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .items_center()
            .child(phone::dim(STAGE))
            .occlude()
            // A click on the dark area around the text closes the viewer.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close(cx)),
            )
            .child(div().w_full().child(bar))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .mb(px(24.))
                    .w(px(width))
                    .rounded(radius::PANEL)
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.card_line)
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(body),
            );
        focus::trap(root, &self.focus).into_any_element()
    }
}

impl TextViewer {
    /// A screen of its own on a phone, with the text from edge to edge.
    fn on_phone(
        &self,
        ready: bool,
        saving: bool,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let media = self.media.clone();
        let copy = kit::text_button(
            "text-viewer-copy",
            if self.copied {
                diddy_i18n::t!("Copied")
            } else {
                diddy_i18n::t!("Copy All")
            },
            &theme,
        )
        .flex_none()
        .when(!ready, |el| el.opacity(0.4))
        .on_click(cx.listener(move |this, _, _, cx| {
            if ready {
                this.copy_all(cx)
            }
        }));
        let save = IconButton::new(
            "text-viewer-save",
            Icon::Download,
            diddy_i18n::t!("Download"),
        )
        .size(IconButtonSize::Large)
        .on_click(move |_, _, cx| {
            if !saving {
                media_cache::save(&media, cx)
            }
        });
        let bar = phone::nav_bar_back_to(
            self.media.filename.clone(),
            vec![copy.into_any_element(), save.into_any_element()],
            theme.background,
            &theme,
            cx.listener(|this, _, _, cx| this.close(cx)),
        );
        let screen = phone::screen(bar, body)
            .absolute()
            .top_0()
            .left_0()
            .id("text-viewer")
            .track_focus(&self.focus)
            .bg(theme.background)
            .text_color(theme.foreground)
            .occlude();
        focus::trap(screen, &self.focus).into_any_element()
    }
}
