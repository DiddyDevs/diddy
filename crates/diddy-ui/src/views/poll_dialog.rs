use diddy_core::polls::{self, MAX_ANSWERS, MIN_ANSWERS};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, SharedString, Window, div, px};

use crate::components::{
    Button, IconButton, InputEvent, Modal, SegmentedControl, TextInput, h_flex, v_flex,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs};

pub struct PollDialog {
    state: Entity<AppState>,
    form: Option<Form>,
    busy: bool,
    error: Option<SharedString>,
    /// Changes with every dialog, so a late result of a closed one is ignored.
    generation: u64,
}

struct Form {
    room_id: String,
    question: Entity<TextInput>,
    answers: Vec<Entity<TextInput>>,
    disclosed: bool,
    max_selections: Entity<TextInput>,
}

/// What the "Maximum selections" field holds as a number; anything else
/// counts as 1. [`polls::check_draft`] keeps it within the answers.
pub fn parse_max_selections(text: &str) -> usize {
    text.trim().parse::<usize>().unwrap_or(1).max(1)
}

impl PollDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: AppState::global(cx),
            form: None,
            busy: false,
            error: None,
            generation: 0,
        }
    }

    fn input(
        &self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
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
                _ => {}
            },
        )
        .detach();
        input
    }

    pub fn open(&mut self, room_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.input(diddy_i18n::t!("Question"), window, cx);
        let answers = (0..MIN_ANSWERS)
            .map(|_| self.input(diddy_i18n::tc!("poll", "Answer"), window, cx))
            .collect();
        let max_selections = self.input("1", window, cx);
        max_selections.update(cx, |input, cx| input.set_value("1", window, cx));
        question.focus_handle(cx).focus(window, cx);
        self.form = Some(Form {
            room_id,
            question,
            answers,
            disclosed: true,
            max_selections,
        });
        self.busy = false;
        self.error = None;
        self.generation += 1;
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        self.busy = false;
        self.error = None;
        self.generation += 1;
        cx.notify();
    }

    fn add_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input(diddy_i18n::tc!("poll", "Answer"), window, cx);
        if let Some(form) = &mut self.form
            && form.answers.len() < MAX_ANSWERS
        {
            input.focus_handle(cx).focus(window, cx);
            form.answers.push(input);
            cx.notify();
        }
    }

    fn remove_answer(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form
            && form.answers.len() > MIN_ANSWERS
            && index < form.answers.len()
        {
            form.answers.remove(index);
            cx.notify();
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        if self.busy {
            return;
        }
        let answers: Vec<String> = form
            .answers
            .iter()
            .map(|a| a.read(cx).value().to_owned())
            .collect();
        let draft = match polls::check_draft(
            form.question.read(cx).value(),
            &answers,
            form.disclosed,
            parse_max_selections(form.max_selections.read(cx).value()),
        ) {
            Ok(draft) => draft,
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
                return;
            }
        };
        let request = self
            .state
            .read(cx)
            .core()
            .send_poll(form.room_id.clone(), draft);
        self.busy = true;
        self.error = None;
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(()) => this.close(cx),
                    Err(err) => {
                        tracing::warn!("sending the poll failed: {err:#}");
                        this.busy = false;
                        this.error = Some(
                            diddy_i18n::t!("Could not send the poll. Please try again.").into(),
                        );
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn render_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let label = |text: &'static str| {
            div()
                .text_size(fs(font_size::BODY))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(text)
        };
        let removable = form.answers.len() > MIN_ANSWERS;
        let answers = form.answers.iter().enumerate().map(|(index, input)| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(fs(70.))
                        .flex_none()
                        .text_size(fs(font_size::BODY))
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(diddy_i18n::t!(
                            "Answer {{count}}",
                            count = index + 1
                        ))),
                )
                .child(div().flex_1().min_w_0().child(input.clone()))
                .when(removable, |row| {
                    row.child(
                        IconButton::new(
                            ("poll-remove-answer", index),
                            Icon::Cross,
                            diddy_i18n::t!("Remove"),
                        )
                        .danger()
                        .on_click({
                            let this = cx.weak_entity();
                            move |_, _, cx| {
                                this.update(cx, |this, cx| this.remove_answer(index, cx))
                                    .ok();
                            }
                        }),
                    )
                })
        });
        let view = cx.weak_entity();
        let results = SegmentedControl::new(
            "poll-results",
            vec![
                diddy_i18n::tc!("poll results", "Open").into(),
                diddy_i18n::tc!("poll results", "Hidden").into(),
            ],
            if form.disclosed { 0 } else { 1 },
        )
        .on_select(move |index, _, cx| {
            view.update(cx, |this, cx| {
                if let Some(form) = &mut this.form {
                    form.disclosed = index == 0;
                    cx.notify();
                }
            })
            .ok();
        });
        let body = v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(label(diddy_i18n::t!("Question")))
                    .child(form.question.clone()),
            )
            .child(v_flex().gap_2().children(answers))
            .when(form.answers.len() < MAX_ANSWERS, |body| {
                body.child(
                    h_flex().child(
                        Button::new("poll-add-answer", diddy_i18n::t!("+ Add answer"))
                            .ghost()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_answer(window, cx)),
                            ),
                    ),
                )
            })
            .child(
                v_flex()
                    .gap_1()
                    .child(diddy_i18n::t!("Results"))
                    .child(h_flex().child(results))
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(if form.disclosed {
                                diddy_i18n::t!("Show results immediately.")
                            } else {
                                diddy_i18n::t!("Show results after the end.")
                            }),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label(diddy_i18n::t!("Maximum selections")))
                    .child(form.max_selections.clone()),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.danger)
                    .child(error)
            }));
        Modal::new("poll-dialog", diddy_i18n::t!("Create Poll"))
            .width(px(420.))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(body)
            .footer(
                Button::new("poll-dialog-cancel", diddy_i18n::t!("Cancel"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .footer(
                Button::new(
                    "poll-dialog-create",
                    if self.busy {
                        diddy_i18n::t!("Sending…")
                    } else {
                        diddy_i18n::t!("Create Poll")
                    },
                )
                .primary()
                .loading(self.busy)
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
            .into_any_element()
    }
}

impl Render for PollDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.form {
            Some(form) => self.render_form(form, cx),
            None => div().into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selections_read_as_a_number_of_at_least_one() {
        assert_eq!(parse_max_selections(" 3 "), 3);
        assert_eq!(parse_max_selections("0"), 1);
        assert_eq!(parse_max_selections("two"), 1);
        assert_eq!(parse_max_selections(""), 1);
    }
}
