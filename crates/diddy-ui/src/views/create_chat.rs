//! Create Chat: the page behind "New Message", where the user starts a direct
//! chat by typing a user ID and choosing whether it is encrypted.

use gpui::prelude::*;
use gpui::{Entity, Focusable, FontWeight, SharedString, Window, div, px};

use super::sidebar::HEADER_HEIGHT;
use crate::components::{Button, InputEvent, TextInput, Toggle, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::{self, RailSelection};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

const CONTENT_WIDTH: f32 = 520.;

pub struct CreateChatView {
    state: Entity<AppState>,
    user_id: Entity<TextInput>,
    encrypted: bool,
    invalid_user_id: bool,
    busy: bool,
    error: Option<SharedString>,
}

impl CreateChatView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let user_id = cx.new(|cx| TextInput::new(window, cx).placeholder("@username:server"));
        cx.subscribe_in(
            &user_id,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.edited(cx),
                InputEvent::PressEnter { .. } => this.create(window, cx),
                InputEvent::PressEscape => this.state.update(cx, |state, cx| state.close_page(cx)),
                _ => {}
            },
        )
        .detach();
        user_id.focus_handle(cx).focus(window, cx);
        Self {
            state,
            user_id,
            encrypted: true,
            invalid_user_id: false,
            busy: false,
            error: None,
        }
    }

    /// The user changed the user ID, so the errors about the old one are
    /// stale.
    fn edited(&mut self, cx: &mut Context<Self>) {
        if self.invalid_user_id || self.error.is_some() {
            self.invalid_user_id = false;
            self.error = None;
            cx.notify();
        }
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.invalid_user_id = false;
        self.error = None;
        let user_id = self.user_id.read(cx).value().trim().to_string();
        if user_id.is_empty() {
            cx.notify();
            return;
        }
        if !rail::looks_like_user_id(&user_id) {
            self.invalid_user_id = true;
            cx.notify();
            return;
        }
        self.busy = true;
        cx.notify();

        let create = self
            .state
            .read(cx)
            .core()
            .create_chat(user_id, self.encrypted);
        cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(room_id) => {
                        this.user_id
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.state.update(cx, |state, cx| {
                            state.select_rail(RailSelection::Home, cx);
                            state.select_room_when_available(room_id, cx);
                        });
                    }
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }
}

impl Render for CreateChatView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let this = cx.entity().downgrade();
        let label = |text: &'static str| {
            div()
                .text_size(fs(font_size::BODY))
                .font_weight(FontWeight::MEDIUM)
                .child(text)
        };
        let warning = |text: SharedString, color| {
            h_flex()
                .gap(px(6.))
                .text_color(color)
                .child(icon(Icon::Warning, px(16.)))
                .child(
                    div()
                        .text_size(fs(font_size::BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(text),
                )
        };

        let form = v_flex()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .gap(px(24.))
            .child(
                v_flex()
                    .items_center()
                    .gap(px(8.))
                    .pb(px(8.))
                    .child(icon(Icon::Mention, px(40.)))
                    .child(
                        div()
                            .text_size(fs(font_size::TITLE2))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Create Chat")),
                    )
                    .child(
                        div()
                            .text_size(fs(font_size::BODY))
                            .text_color(theme.muted_foreground)
                            .text_center()
                            .child(diddy_i18n::t!(
                                "Start a private, encrypted chat by entering a user ID."
                            )),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(label(diddy_i18n::t!("User ID")))
                    .child(self.user_id.clone())
                    .when(self.invalid_user_id, |el| {
                        el.child(warning(
                            diddy_i18n::t!("Please enter a valid User ID.").into(),
                            theme.danger,
                        ))
                    }),
            )
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(label(diddy_i18n::t!("Options")))
                    .child(
                        h_flex()
                            .p(px(12.))
                            .gap(px(16.))
                            .rounded(radius::CONTROL)
                            .bg(theme.surface_variant)
                            .border_1()
                            .border_color(theme.surface_variant_line)
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(fs(font_size::BODY))
                                            .child(diddy_i18n::t!("End-to-End Encryption")),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(font_size::CAPTION))
                                            .text_color(theme.muted_foreground)
                                            .child(
                                                diddy_i18n::t!(
                                                    "Once this feature is enabled, it can't be disabled after the room is created."
                                                ),
                                            ),
                                    ),
                            )
                            .child(
                                Toggle::new("create-chat-encryption", self.encrypted)
                                    .disabled(self.busy)
                                    .on_change(move |checked, _, cx| {
                                        this.update(cx, |this, cx| {
                                            this.encrypted = checked;
                                            cx.notify();
                                        })
                                        .ok();
                                    }),
                            ),
                    ),
            )
            .children(self.error.clone().map(|error| warning(error, theme.danger)))
            .child(
                Button::new("create-chat-submit", diddy_i18n::t!("Create"))
                    .primary()
                    .tall()
                    .loading(self.busy)
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
            );

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(icon(Icon::Mention, px(20.)))
                    .child(
                        div()
                            .text_size(fs(font_size::CALLOUT))
                            .line_height(fs(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Create Chat")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("create-chat-close")
                            .size(px(36.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(radius::CONTROL)
                            .cursor_pointer()
                            .hover(|el| el.bg(theme.list_hover))
                            .child(icon(Icon::Cross, px(20.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |state, cx| state.close_page(cx))
                            })),
                    ),
            )
            .child(
                div()
                    .id("create-chat-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(
                        h_flex()
                            .justify_center()
                            .px(px(16.))
                            .py(px(32.))
                            .child(form),
                    ),
            )
    }
}
