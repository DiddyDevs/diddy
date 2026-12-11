//! The "Seen by" row under the composer, like the previous client's: the
//! faces of the people who have read the newest event, and a dialog that lists
//! them. The wording and the face rules are plain functions.

use diddy_core::{ItemKind, TimelineItem, UserRef};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Window, div, px};

use super::Workspace;
use crate::components::{Avatar, Button, Modal, h_flex, v_flex};
use crate::theme::{ActiveTheme as _, font_size};

/// Most faces in the row.
const MAX_FACES: usize = 4;

/// Who read up to which event: the newest event of the room and its readers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readers {
    pub event_id: String,
    pub users: Vec<UserRef>,
}

/// The newest event with an ID, and those of its readers who are not `own_id`.
pub fn latest_readers(items: &[TimelineItem], own_id: Option<&str>) -> Option<Readers> {
    items.iter().rev().find_map(|item| match &item.kind {
        ItemKind::Event(event) => Some(Readers {
            event_id: event.event_id.clone()?,
            users: event
                .read_receipts
                .iter()
                .filter(|user| Some(user.id.as_str()) != own_id)
                .cloned()
                .collect(),
        }),
        _ => None,
    })
}

/// "Seen by Ava" for one reader, "Seen by 3" for more; nothing for nobody.
pub fn seen_by_text(users: &[UserRef]) -> Option<String> {
    match users {
        [] => None,
        [one] => Some(format!("Seen by {}", one.name)),
        many => Some(format!("Seen by {}", many.len())),
    }
}

/// The faces to draw: at most [`MAX_FACES`].
pub fn faces(users: &[UserRef]) -> &[UserRef] {
    &users[..users.len().min(MAX_FACES)]
}

/// Names in a tooltip: "Ava, Ben, Cy".
pub fn names_list(users: &[UserRef]) -> String {
    users
        .iter()
        .map(|user| user.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

impl Workspace {
    /// The row under the composer: right-aligned faces and text, 28 px high.
    pub(super) fn render_seen_by(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let own = self.state.read(cx).own_user_id().map(str::to_owned);
        let readers = self
            .timeline
            .read(cx)
            .readers(own.as_deref())
            .filter(|readers| !readers.users.is_empty());
        let row = h_flex()
            .id("seen-by")
            .h(px(28.))
            .flex_none()
            .w_full()
            .px(px(16.))
            .gap(px(8.))
            .justify_end();
        let Some(readers) = readers else {
            return row.into_any_element();
        };
        let text = seen_by_text(&readers.users).unwrap_or_default();
        let tip = names_list(&readers.users);
        let color = theme.foreground.opacity(0.75);
        let hover = theme.primary;
        let ring = theme.background;
        let faces = h_flex()
            .flex_none()
            .children(
                faces(&readers.users)
                    .iter()
                    .enumerate()
                    .map(|(index, user)| {
                        div()
                            .ml(px(if index == 0 { 0. } else { -6. }))
                            .rounded_full()
                            .border_2()
                            .border_color(ring)
                            .child(
                                Avatar::new(user.name.clone())
                                    .seed(user.id.clone())
                                    .image(user.avatar_url.clone())
                                    .person()
                                    .size(px(18.)),
                            )
                    }),
            );
        row.cursor_pointer()
            .text_color(color)
            .hover(move |el| el.text_color(hover))
            .tooltip(move |_, cx| crate::components::Tooltip::text(tip.clone(), cx))
            .child(faces)
            .child(
                div()
                    .truncate()
                    .text_size(px(font_size::CAPTION))
                    .child(text),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.readers_open = true;
                cx.notify();
            }))
            .into_any_element()
    }

    /// The dialog listing everyone who read up to the newest event. Opened by
    /// the row, and by `open_readers` for the message menu later.
    pub(super) fn render_readers_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.readers_open {
            return None;
        }
        let own = self.state.read(cx).own_user_id().map(str::to_owned);
        let readers = self.timeline.read(cx).readers(own.as_deref())?;
        let close = Button::new("readers-close", "Close")
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.readers_open = false;
                cx.notify();
            }));
        let rows = readers.users.iter().enumerate().map(|(index, user)| {
            let hover = cx.theme().list_hover;
            let target = user.clone();
            h_flex()
                .id(("reader", index))
                .h(px(40.))
                .px(px(8.))
                .gap(px(12.))
                .rounded(crate::theme::radius::ROW)
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .child(
                    Avatar::new(user.name.clone())
                        .seed(user.id.clone())
                        .image(user.avatar_url.clone())
                        .person()
                        .size(px(32.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(font_size::BODY))
                        .child(user.name.clone()),
                )
                .on_click(cx.listener(move |this, _, window: &mut Window, cx| {
                    this.readers_open = false;
                    this.open_profile_card(target.clone(), window, cx);
                }))
        });
        Some(
            Modal::new("readers", "Seen by")
                .width(px(360.))
                .child(
                    v_flex()
                        .id("readers-list")
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .footer(close)
                .into_any_element(),
        )
    }

    /// Opens the readers dialog for the newest event.
    #[allow(dead_code)]
    pub(super) fn open_readers(&mut self, cx: &mut Context<Self>) {
        self.readers_open = true;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::{EventContent, EventItem, MessageStyle};

    fn user(id: &str, name: &str) -> UserRef {
        UserRef {
            id: id.into(),
            name: name.into(),
            avatar_url: None,
        }
    }

    #[test]
    fn one_reader_is_named_more_are_counted() {
        assert_eq!(seen_by_text(&[]), None);
        assert_eq!(
            seen_by_text(&[user("@a:x", "Ava")]).as_deref(),
            Some("Seen by Ava")
        );
        assert_eq!(
            seen_by_text(&[user("@a:x", "Ava"), user("@b:x", "Ben"), user("@c:x", "Cy")])
                .as_deref(),
            Some("Seen by 3")
        );
    }

    #[test]
    fn at_most_four_faces() {
        let users: Vec<_> = (0..6).map(|n| user(&format!("@{n}:x"), "x")).collect();
        assert_eq!(faces(&users).len(), 4);
        assert_eq!(faces(&users[..2]).len(), 2);
        assert!(faces(&[]).is_empty());
    }

    #[test]
    fn names_are_listed_in_order() {
        assert_eq!(
            names_list(&[user("@a:x", "Ava"), user("@b:x", "Ben")]),
            "Ava, Ben"
        );
    }

    fn event(id: Option<&str>, readers: Vec<UserRef>) -> TimelineItem {
        TimelineItem {
            id: id.unwrap_or("local").into(),
            kind: ItemKind::Event(EventItem {
                event_id: id.map(str::to_owned),
                transaction_id: None,
                sender: user("@s:x", "S"),
                timestamp_ms: 0,
                is_own: false,
                send_state: diddy_core::SendState::Sent,
                read_receipts: readers,
                content: EventContent::Message {
                    body: "hi".into(),
                    formatted_html: None,
                    style: MessageStyle::Text,
                    edited: false,
                },
                relations: Default::default(),
                category: Default::default(),
                card: None,
                card_action: false,
                mentions_me: false,
            }),
        }
    }

    #[test]
    fn the_newest_event_decides_and_we_are_left_out() {
        let items = vec![
            event(Some("$1"), vec![user("@a:x", "Ava")]),
            event(Some("$2"), vec![user("@me:x", "Me"), user("@b:x", "Ben")]),
        ];
        let readers = latest_readers(&items, Some("@me:x")).expect("an event");
        assert_eq!(readers.event_id, "$2");
        assert_eq!(readers.users, vec![user("@b:x", "Ben")]);
        assert_eq!(latest_readers(&[], Some("@me:x")), None);
    }
}
