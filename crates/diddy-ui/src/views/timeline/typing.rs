//! "**Ava** is typing..." over the bottom edge of the messages.
//!
//! A view of its own, drawn on top of the timeline by the workspace: its dots
//! move all the time, and a view is drawn again as a whole, so inside the
//! timeline they would draw every message again twenty times a second.

use gpui::prelude::*;
use gpui::{Context, Window, div, px};

use super::floats;
use crate::components::h_flex;
use crate::theme::ActiveTheme as _;
use crate::timeline_model::{COMPOSER_COLUMN_WIDTH, typing_parts, typing_visible};

/// Who types in the open room, and whether the pill that says so was closed.
#[derive(Default)]
pub struct TypingPill {
    users: Vec<String>,
    /// The people the pill was dismissed for; it stays hidden until that set
    /// changes.
    dismissed: Option<Vec<String>>,
}

impl TypingPill {
    pub(super) fn set(&mut self, users: Vec<String>, cx: &mut Context<Self>) {
        if self.dismissed.as_ref() != Some(&users) {
            self.dismissed = None;
        }
        if self.users != users {
            self.users = users;
            cx.notify();
        }
    }

    /// Another room was opened.
    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        self.dismissed = None;
        self.set(Vec::new(), cx);
    }
}

impl Render for TypingPill {
    /// The pill hangs over the bottom edge of the messages and takes no room
    /// of its own. It sits in the composer's column (centred, at most 900 px,
    /// 16 px inside) so that it starts where the composer starts.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let parts = typing_visible(&self.users, self.dismissed.as_deref())
            .then(|| typing_parts(&self.users))
            .flatten();
        let Some(parts) = parts else {
            return div().absolute().into_any_element();
        };
        let view = cx.weak_entity();
        let pill = floats::typing_pill(
            parts,
            move |_, cx| {
                view.update(cx, |this, cx| {
                    this.dismissed = Some(this.users.clone());
                    cx.notify();
                })
                .ok();
            },
            &cx.theme().clone(),
        );
        h_flex()
            .absolute()
            .bottom(px(4.))
            .left_0()
            .right_0()
            .justify_center()
            .child(
                h_flex()
                    .w_full()
                    .max_w(px(COMPOSER_COLUMN_WIDTH))
                    .px(px(16.))
                    .child(pill),
            )
            .into_any_element()
    }
}
