//! A poll in the timeline, like the previous client's `PollContent` (#105):
//! the question, a hint, one row per answer with a bar behind it showing its
//! share of the votes, and the number of votes. A click on an answer votes.

use diddy_core::PollContent;
use diddy_core::polls::{count_label, footer, hint, share, toggle_selection};
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, FontWeight, SharedString, div, px, relative};

use super::message_actions::{ActionHandler, MessageAction};
use crate::components::{h_flex, v_flex};
use crate::theme::Theme;

pub struct PollCard<'a> {
    pub id: ElementId,
    pub poll: &'a PollContent,
    pub me: Option<&'a str>,
    /// Sending reactions is allowed, as the previous client asks for voting.
    pub can_vote: bool,
    /// The last vote could not be sent.
    pub failed: bool,
}

impl PollCard<'_> {
    pub fn render(self, theme: &Theme, on_action: ActionHandler) -> AnyElement {
        let poll = self.poll;
        let tally = poll.tally(self.me);
        let multi = poll.multiple();
        let open = !poll.ended && self.can_vote;
        let on = theme.foreground;
        let answers = poll.answers.iter().enumerate().map(|(index, answer)| {
            let chosen = tally.mine.contains(&answer.id);
            let count = tally.counts[index];
            let top = poll.ended && tally.top.contains(&index);
            let fraction = share(count, tally.voters);
            let next = toggle_selection(&tally.mine, &answer.id, poll.max_selections);
            let changes = next != tally.mine;
            let on_action = on_action.clone();
            let mark = div()
                .relative()
                .flex_none()
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .border_2()
                .text_size(px(12.))
                .when(multi, |el| el.rounded(px(5.)))
                .when(!multi, |el| el.rounded_full())
                .map(|el| {
                    if chosen {
                        el.bg(theme.primary)
                            .border_color(theme.primary)
                            .text_color(theme.primary_foreground)
                            .child("✓")
                    } else {
                        el.border_color(on.opacity(0.45))
                    }
                });
            div()
                .id(ElementId::NamedChild(
                    std::sync::Arc::new(self.id.clone()),
                    index.to_string().into(),
                ))
                .relative()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(40.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(on.opacity(0.07))
                .border(if chosen { px(2.) } else { px(1.) })
                .border_color(if chosen {
                    theme.primary
                } else {
                    on.opacity(0.10)
                })
                .when(open, |el| {
                    el.cursor_pointer()
                        .hover(move |style| style.bg(on.opacity(0.12)))
                })
                .when(open && changes, |el| {
                    el.on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_action(MessageAction::Vote(next.clone()), window, cx);
                    })
                })
                .when(tally.show_results, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(relative(fraction))
                            .bg(theme.primary.opacity(if top { 0.38 } else { 0.22 })),
                    )
                })
                .child(mark)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.))
                        .when(top, |el| el.font_weight(FontWeight::SEMIBOLD))
                        .child(SharedString::from(answer.text.clone())),
                )
                .when(tally.show_results, |el| {
                    el.child(
                        div()
                            .relative()
                            .flex_none()
                            .text_size(px(13.))
                            .opacity(0.85)
                            .child(SharedString::from(count_label(count, tally.voters))),
                    )
                })
        });
        v_flex()
            .max_w(px(420.))
            .w_full()
            .px(px(14.))
            .pt(px(12.))
            .pb(px(10.))
            .gap(px(8.))
            .rounded(px(14.))
            .bg(theme.surface_variant)
            .border_1()
            .border_color(on.opacity(0.08))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(SharedString::from(poll.question.clone())),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .opacity(0.7)
                    .child(SharedString::from(hint(poll))),
            )
            .child(v_flex().gap(px(6.)).children(answers))
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .text_size(px(12.))
                    .opacity(0.75)
                    .child(SharedString::from(footer(&tally, self.failed)))
                    .when(poll.ended, |el| el.child("Ended")),
            )
            .into_any_element()
    }
}
