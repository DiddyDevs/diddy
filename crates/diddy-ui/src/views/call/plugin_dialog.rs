use diddy_plugins::call_view::CallDialog;
use gpui::prelude::*;
use gpui::{Context, EventEmitter, FocusHandle, Focusable, Window, div, px};

use crate::components::{Button, InputEvent, Modal, TextInput, v_flex};
use crate::native::FieldKind;
use crate::plugin_page;
use crate::plugin_page_model::can_submit;
use crate::theme::ActiveTheme as _;

/// The dialog has nothing more to do: the plugin took the text, or the user gave up.
pub struct PluginDialogClosed;

pub struct PluginDialog {
    pub(super) plugin: String,
    spec: CallDialog,
    input: gpui::Entity<TextInput>,
    /// What the plugin refused the text submitted last for.
    error: Option<gpui::SharedString>,
    /// The plugin is looking at the text.
    starting: bool,
}

impl EventEmitter<PluginDialogClosed> for PluginDialog {}

impl Focusable for PluginDialog {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl PluginDialog {
    pub fn new(
        plugin: String,
        spec: CallDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = spec.placeholder.clone();
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Prose)
                .placeholder(placeholder)
        });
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
            plugin,
            spec,
            input,
            error: None,
            starting: false,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(PluginDialogClosed);
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_owned();
        if !can_submit(&text) || self.starting {
            return;
        }
        self.starting = true;
        let started = plugin_page::press(
            self.plugin.clone(),
            self.spec.id.clone(),
            Some(text.trim().to_owned()),
            cx,
        );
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

impl Render for PluginDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let name = plugin_page::name(&self.plugin, cx);
        let several = plugin_page::views(cx).count() > 1;
        let typed = can_submit(self.input.read(cx).value());
        Modal::new("plugin-dialog", self.spec.title.clone())
            .width(px(460.))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(
                v_flex()
                    .gap_3()
                    // The title often names the plugin already.
                    .when(several && name != self.spec.title, |el| {
                        el.child(div().text_color(theme.muted_foreground).child(name))
                    })
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(self.spec.description.clone()),
                    )
                    .child(self.input.clone())
                    .children(
                        self.error
                            .clone()
                            .map(|error| div().text_color(theme.danger).child(error)),
                    ),
            )
            .footer(
                Button::new("plugin-dialog-cancel", diddy_i18n::t!("Cancel"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("plugin-dialog-submit", self.spec.submit.clone())
                    .primary()
                    .disabled(!typed || self.starting)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }
}
