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

/// Everyone who has read up to the event `event_id`: whose read receipt sits
/// on it or on a newer event, newest first and each once, as the previous
/// client's "Read Receipts" (`useRoomEventReaders`). Nobody if the event is not
/// in `items`.
pub fn event_readers(items: &[TimelineItem], event_id: &str) -> Vec<UserRef> {
    let mut users: Vec<UserRef> = Vec::new();
    for item in items.iter().rev() {
        let ItemKind::Event(event) = &item.kind else {
            continue;
        };
        for user in &event.read_receipts {
            if !users.iter().any(|known| known.id == user.id) {
                users.push(user.clone());
            }
        }
        if event.event_id.as_deref() == Some(event_id) {
            return users;
        }
    }
    Vec::new()
}

/// Which readers the "Seen by" dialog lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadersDialog {
    /// Those of the newest event, kept current: the row under the composer.
    Latest,
    /// Those of one message, from its menu's "Read Receipts".
    Of(Vec<UserRef>),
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
                                    .place(crate::avatar_motion_model::AvatarPlace::MemberList)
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
                this.readers = Some(ReadersDialog::Latest);
                cx.notify();
            }))
            .into_any_element()
    }

    /// The dialog listing everyone who read up to the newest event, or up to
    /// the message whose "Read Receipts" was picked. We are left out.
    pub(super) fn render_readers_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let own = self.state.read(cx).own_user_id().map(str::to_owned);
        let users: Vec<UserRef> = match self.readers.as_ref()? {
            ReadersDialog::Latest => self.timeline.read(cx).readers(own.as_deref())?.users,
            ReadersDialog::Of(users) => users
                .iter()
                .filter(|user| Some(user.id.as_str()) != own.as_deref())
                .cloned()
                .collect(),
        };
        let close = Button::new("readers-close", "Close")
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.readers = None;
                cx.notify();
            }));
        let empty = users.is_empty().then(|| {
            div()
                .px(px(8.))
                .py(px(12.))
                .text_size(px(font_size::BODY))
                .text_color(cx.theme().muted_foreground)
                .child("Nobody has read this yet.")
        });
        let rows = users.iter().enumerate().map(|(index, user)| {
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
                        .place(crate::avatar_motion_model::AvatarPlace::MemberList)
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
                    this.readers = None;
                    this.open_profile_card(target.clone(), window, cx);
                }))
        });
        Some(
            Modal::new("readers", "Seen by")
                .width(px(360.))
                .on_close(cx.listener(|this, _, _, cx| {
                    this.readers = None;
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .id("readers-list")
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .children(empty)
                        .children(rows),
                )
                .footer(close)
                .into_any_element(),
        )
    }

    /// "Read Receipts" from a message's menu.
    pub(super) fn open_readers(&mut self, users: Vec<UserRef>, cx: &mut Context<Self>) {
        self.readers = Some(ReadersDialog::Of(users));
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

    #[test]
    fn a_message_is_read_by_everyone_at_it_or_past_it() {
        let items = vec![
            event(Some("$1"), vec![user("@a:x", "Ava")]),
            event(Some("$2"), vec![user("@b:x", "Ben")]),
            event(None, Vec::new()),
            event(Some("$3"), vec![user("@c:x", "Cy"), user("@b:x", "Ben")]),
        ];
        let ids = |users: Vec<UserRef>| users.into_iter().map(|u| u.id).collect::<Vec<_>>();
        assert_eq!(ids(event_readers(&items, "$3")), ["@c:x", "@b:x"]);
        // Ben counts once, though two receipts are seen on the way down.
        assert_eq!(ids(event_readers(&items, "$2")), ["@c:x", "@b:x"]);
        assert_eq!(ids(event_readers(&items, "$1")), ["@c:x", "@b:x", "@a:x"]);
        assert!(event_readers(&items, "$gone").is_empty());
    }
}
