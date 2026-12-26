//! "New Message": the page where the user starts a direct chat, by picking
//! somebody or typing a user ID, and chooses whether it is encrypted.

use gpui::prelude::*;
use gpui::{Entity, Focusable, FontWeight, SharedString, Window, div, px};

use super::room_dialogs::choice::switch_row;
use super::room_dialogs::people::{PeopleEvent, PeoplePicker};
use super::sidebar::HEADER_HEIGHT;
use crate::components::{Button, IconButton, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::rail::RailSelection;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs};

const CONTENT_WIDTH: f32 = 480.;

pub struct CreateChatView {
    state: Entity<AppState>,
    people: Entity<PeoplePicker>,
    encrypted: bool,
    invalid_user_id: bool,
    busy: bool,
    error: Option<SharedString>,
}

impl CreateChatView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let people = cx.new(|cx| PeoplePicker::new(diddy_i18n::t!("To"), true, window, cx));
        cx.subscribe_in(
            &people,
            window,
            |this, _, event: &PeopleEvent, window, cx| match event {
                PeopleEvent::Changed => this.edited(cx),
                PeopleEvent::Submit => this.create(window, cx),
                PeopleEvent::Escape => this.state.update(cx, |state, cx| state.close_page(cx)),
            },
        )
        .detach();
        people.focus_handle(cx).focus(window, cx);
        Self {
            state,
            people,
            encrypted: true,
            invalid_user_id: false,
            busy: false,
            error: None,
        }
    }

    /// The user changed the choice, so the errors about the old one are stale.
    fn edited(&mut self, cx: &mut Context<Self>) {
        self.invalid_user_id = false;
        self.error = None;
        cx.notify();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.invalid_user_id = false;
        self.error = None;
        // An ID still in the field counts over the person picked before it.
        let Some(user_id) = self.people.read(cx).targets(cx).pop() else {
            self.invalid_user_id = true;
            cx.notify();
            return;
        };
        self.busy = true;
        cx.notify();

        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let create = self
            .state
            .read(cx)
            .core()
            .create_chat(user_id.clone(), self.encrypted);
        cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(room_id) => {
                        this.people
                            .update(cx, |people, cx| people.finish(&[user_id], window, cx));
                        this.state.update(cx, |state, cx| {
                            state.show_asked_room(ticket, RailSelection::Home, room_id, cx);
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
        let ready = !self.people.read(cx).targets(cx).is_empty();
        let warning = |text: SharedString| {
            h_flex()
                .gap(px(6.))
                .text_color(theme.danger)
                .text_size(fs(font_size::BODY))
                .child(icon(Icon::Warning, px(16.)))
                .child(div().flex_1().min_w_0().child(text))
        };

        let form = v_flex()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .gap(px(16.))
            // A phone's title says it; the field says what goes in.
            .children((theme.cell.is_none()).then(|| {
                div()
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!(
                        "Start a direct chat with somebody you know or with any Matrix ID."
                    ))
            }))
            .child(self.people.clone())
            .when(self.invalid_user_id, |el| {
                el.child(warning(
                    diddy_i18n::t!("Please enter a valid User ID.").into(),
                ))
            })
            .child(switch_row(
                "create-chat-encryption",
                diddy_i18n::t!("End-to-End Encryption"),
                diddy_i18n::t!("Can't be turned off once the room exists."),
                self.encrypted,
                move |checked, _, cx| {
                    this.update(cx, |this, cx| {
                        this.encrypted = checked;
                        cx.notify();
                    })
                    .ok();
                },
                &theme,
            ))
            .children(self.error.clone().map(warning))
            .child(
                div()
                    .flex()
                    .map(|el| {
                        // As wide as the form on a phone, like the buttons of its sheets.
                        if crate::state::on_phone(cx) {
                            el.flex_col()
                        } else {
                            el.justify_end()
                        }
                    })
                    .child(
                        Button::new("create-chat-submit", diddy_i18n::t!("Start Chat"))
                            .primary()
                            .map(|button| {
                                if crate::state::on_phone(cx) {
                                    button.large()
                                } else {
                                    button.tall()
                                }
                            })
                            .loading(self.busy)
                            .disabled(self.busy || !ready)
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    ),
            );

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(if crate::state::on_phone(cx) {
                let title = diddy_i18n::t!("New Message");
                super::phone::nav_bar(title, Vec::new(), theme.window, &theme)
            } else {
                h_flex()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(icon(Icon::Mention, px(20.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CALLOUT))
                            .line_height(fs(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("New Message")),
                    )
                    .child(
                        IconButton::new("create-chat-close", Icon::Cross, diddy_i18n::t!("Close"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |state, cx| state.close_page(cx))
                            })),
                    )
            })
            .child(
                div()
                    .id("create-chat-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(
                        h_flex()
                            .justify_center()
                            .px(px(16.))
                            .py(px(if crate::state::on_phone(cx) { 8. } else { 24. }))
                            .child(form),
                    ),
            )
    }
}
