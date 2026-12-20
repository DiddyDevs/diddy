//! "Paste a YouTube link": the dialog of the call bar's Watch together button, as the previous
//! client's `WatchLinkDialog`. The watch together plugin decides what counts as a link and says
//! so; the wording of the dialog is in `watch_together_model`.

use gpui::prelude::*;
use gpui::{Context, EventEmitter, FocusHandle, Focusable, Window, div, px};

use crate::components::{Button, InputEvent, Modal, TextInput, v_flex};
use crate::theme::ActiveTheme as _;
use crate::watch_together;
use crate::watch_together_model::{LINK_EXPLANATION, can_submit};

/// The dialog has nothing more to do: the video started, or the user gave up.
pub struct WatchLinkClosed;

pub struct WatchLinkDialog {
    input: gpui::Entity<TextInput>,
    /// What went wrong with the link that was submitted last.
    error: Option<gpui::SharedString>,
    /// The plugin is looking at the link.
    starting: bool,
}

impl EventEmitter<WatchLinkClosed> for WatchLinkDialog {}

impl Focusable for WatchLinkDialog {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl WatchLinkDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new(window, cx).placeholder("https://youtu.be/…"));
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.submit(cx),
                InputEvent::PressEscape => this.close(cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        input.focus_handle(cx).focus(window, cx);
        Self {
            input,
            error: None,
            starting: false,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(WatchLinkClosed);
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_owned();
        if !can_submit(&text) || self.starting {
            return;
        }
        self.starting = true;
        let started = watch_together::start(&text, cx);
        cx.spawn(async move |this, cx| {
            let result = started.await;
            this.update(cx, |this, cx| {
                this.starting = false;
                match result {
                    Ok(()) => this.close(cx),
                    Err(problem) => {
                        this.error = Some(problem.into());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Render for WatchLinkDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let typed = can_submit(self.input.read(cx).value());
        Modal::new("watch-link-dialog", "Watch together")
            .width(px(460.))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(LINK_EXPLANATION),
                    )
                    .child(self.input.clone())
                    .children(
                        self.error
                            .clone()
                            .map(|error| div().text_color(theme.danger).child(error)),
                    ),
            )
            .footer(
                Button::new("watch-link-cancel", "Cancel")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("watch-link-start", "Start for everyone")
                    .primary()
                    .disabled(!typed || self.starting)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }
}
