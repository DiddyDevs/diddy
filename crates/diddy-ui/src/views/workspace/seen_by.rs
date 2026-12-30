use std::collections::HashSet;
use std::rc::Rc;

use diddy_core::{EventCategory, ItemKind, TimelineItem, UserRef};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Window, div, px};

use super::Workspace;
use crate::components::{Avatar, Button, Modal, focus, h_flex, v_flex};
use crate::phone_model::TOUCH_TARGET;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::timeline_model::{COMPOSER_COLUMN_WIDTH, PHONE_EDGE};

/// Most faces in the row.
const MAX_FACES: usize = 4;

/// Who read up to which event: our newest sent message and its readers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readers {
    pub event_id: String,
    pub users: Vec<UserRef>,
}

/// Our newest message with an ID and everyone but `own_id` who has read up to
/// it: the row reports who has seen *our* last message (#216), so there is
/// nothing to report in a room where we have not written (#433). Our join and
/// other state events are not messages and do not count.
pub fn latest_readers(items: &[TimelineItem], own_id: Option<&str>) -> Option<Readers> {
    let event_id = items.iter().rev().find_map(|item| match &item.kind {
        ItemKind::Event(event) if event.is_own && event.category == EventCategory::Message => {
            event.event_id.clone()
        }
        _ => None,
    })?;
    let users = event_readers(items, &event_id)
        .into_iter()
        .filter(|user| Some(user.id.as_str()) != own_id)
        .collect();
    Some(Readers { event_id, users })
}

/// Everyone who has read up to the event `event_id`: whose read receipt sits
/// on it or on a newer event, newest first and each once, as the previous
/// client's "Read Receipts" (`useRoomEventReaders`). Nobody if the event is not
/// in `items`.
pub fn event_readers(items: &[TimelineItem], event_id: &str) -> Vec<UserRef> {
    let mut users: Vec<UserRef> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for item in items.iter().rev() {
        let ItemKind::Event(event) = &item.kind else {
            continue;
        };
        for user in &event.read_receipts {
            if seen.insert(user.id.as_str()) {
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
    /// Those of our last message, kept current: the row under the composer.
    Latest,
    /// Those of one message, from its menu's "Read Receipts".
    Of(Vec<UserRef>),
}

fn dialog_readers<'a>(
    users: &'a [UserRef],
    own_id: Option<&'a str>,
) -> impl Iterator<Item = &'a UserRef> {
    users
        .iter()
        .filter(move |user| Some(user.id.as_str()) != own_id)
}

/// "Seen by Ava" for one reader, "Seen by 3" for more; nothing for nobody.
pub fn seen_by_text(users: &[UserRef]) -> Option<String> {
    match users {
        [] => None,
        [one] => Some(diddy_i18n::t!("Seen by {{name}}", name = one.name)),
        many => Some(diddy_i18n::t!("Seen by {{count}}", count = many.len())),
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
    /// The row under the composer: right-aligned faces and text, in the
    /// composer's column.
    pub(super) fn render_seen_by(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let own = self.state.read(cx).own_user_id().map(str::to_owned);
        let readers = self
            .timeline
            .read(cx)
            .readers(own.as_deref())
            .filter(|readers| !readers.users.is_empty());
        let phone = self.state.read(cx).phone;
        if phone {
            return self.phone_seen_by(readers, cx);
        }
        // Room is kept for it, so that nothing moves when it appears.
        let line = |row: AnyElement| {
            h_flex()
                .flex_none()
                .min_h(px(24.))
                .w_full()
                .max_w(px(COMPOSER_COLUMN_WIDTH))
                .mx_auto()
                .px(px(20.))
                .justify_end()
                .child(row)
                .into_any_element()
        };
        let Some(readers) = readers else {
            return line(div().into_any_element());
        };
        let text = seen_by_text(&readers.users).unwrap_or_default();
        let tip_readers = readers.clone();
        let color = theme.muted_foreground;
        let hover = theme.foreground;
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
                                // Still: at this size a GIF shows nothing, and
                                // its frames would redraw the workspace.
                                Avatar::new(user.name.clone())
                                    .seed(user.id.clone())
                                    .image(user.avatar_url.clone())
                                    .size(px(18.)),
                            )
                    }),
            );
        let row = h_flex()
            .id("seen-by")
            .flex_none()
            .min_w_0()
            .px(px(4.))
            .gap(px(6.))
            .rounded(radius::SMALL);
        line(
            focus::control(row, &theme)
                .cursor_pointer()
                .text_color(color)
                .hover(move |el| el.text_color(hover))
                .tooltip(move |_, cx| {
                    crate::components::Tooltip::text(names_list(&tip_readers.users), cx)
                })
                .child(faces)
                .child(
                    div()
                        .truncate()
                        .text_size(fs(font_size::CAPTION))
                        .line_height(fs(20.))
                        .child(text),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.readers = Some(ReadersDialog::Latest);
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// On a phone only their pictures, small and at the end of the messages. A tap says who.
    fn phone_seen_by(&self, readers: Option<Rc<Readers>>, cx: &mut Context<Self>) -> AnyElement {
        const PICTURE: f32 = 16.;
        let ring = cx.theme().background;
        // Room is kept for them, so that nothing moves when they come.
        let line = h_flex()
            .flex_none()
            .w_full()
            .h(px(PICTURE + 4.))
            .justify_end()
            .px(px(PHONE_EDGE - 2.));
        let Some(readers) = readers else {
            return line.into_any_element();
        };
        let label = seen_by_text(&readers.users).unwrap_or_default();
        let faces = faces(&readers.users).iter().enumerate().map(|(at, user)| {
            div()
                .when(at > 0, |el| el.ml(px(-6.)))
                .rounded_full()
                .border_2()
                .border_color(ring)
                .child(
                    Avatar::new(user.name.clone())
                        .seed(user.id.clone())
                        .image(user.avatar_url.clone())
                        .size(px(PICTURE)),
                )
        });
        line.child(
            h_flex()
                .id("seen-by")
                .relative()
                .flex_none()
                .aria_label(label)
                .children(faces)
                // Larger than what one sees, for a finger.
                .child(
                    div()
                        .id("seen-by-target")
                        .absolute()
                        .top(px(-10.))
                        .right(px(-10.))
                        .bottom(px(-8.))
                        .min_w(px(TOUCH_TARGET))
                        .left(px(-10.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.readers = Some(ReadersDialog::Latest);
                            cx.notify();
                        })),
                ),
        )
        .into_any_element()
    }

    /// The dialog listing everyone who read up to our last message, or up to
    /// the message whose "Read Receipts" was picked. We are left out.
    pub(super) fn render_readers_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.readers.as_ref()?;
        let own = self.state.read(cx).own_user_id().map(str::to_owned);
        let latest;
        let users = match dialog {
            ReadersDialog::Latest => {
                latest = self.timeline.read(cx).readers(own.as_deref())?;
                &latest.users
            }
            ReadersDialog::Of(users) => users,
        };
        let mut users = dialog_readers(users, own.as_deref()).peekable();
        let close = Button::new("readers-close", diddy_i18n::t!("Close"))
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.readers = None;
                cx.notify();
            }));
        let empty = users.peek().is_none().then(|| {
            div()
                .px(px(8.))
                .py(px(12.))
                .text_size(fs(font_size::BODY))
                .text_color(cx.theme().muted_foreground)
                .child(diddy_i18n::t!("Nobody has read this yet."))
        });
        let rows = users.enumerate().map(|(index, user)| {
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
                        .size(px(32.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(fs(font_size::BODY))
                        .child(user.name.clone()),
                )
                .on_click(cx.listener(move |this, _, window: &mut Window, cx| {
                    this.readers = None;
                    this.open_profile_card(target.clone(), window, cx);
                }))
        });
        Some(
            Modal::new("readers", diddy_i18n::t!("Seen by"))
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
    fn dialog_borrows_readers_in_order_and_skips_our_account() {
        let users = [user("me", "Me"), user("b", "Ben"), user("a", "Ava")];
        let mut readers = dialog_readers(&users, Some("me"));
        assert!(std::ptr::eq(readers.next().expect("Ben"), &users[1]));
        assert!(std::ptr::eq(readers.next().expect("Ava"), &users[2]));
        assert_eq!(readers.next(), None);
        assert_eq!(dialog_readers(&users, None).count(), 3);
        assert_eq!(dialog_readers(&users[..1], Some("me")).next(), None);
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
        message(id, false, readers)
    }

    fn own(id: Option<&str>, readers: Vec<UserRef>) -> TimelineItem {
        message(id, true, readers)
    }

    fn message(id: Option<&str>, is_own: bool, readers: Vec<UserRef>) -> TimelineItem {
        TimelineItem {
            id: id.unwrap_or("local").into(),
            kind: ItemKind::Event(EventItem {
                event_id: id.map(str::to_owned),
                transaction_id: None,
                sender: user("@s:x", "S"),
                timestamp_ms: 0,
                is_own,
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
                trust: None,
                turns_on_encryption: false,
                encrypted: false,
                is_state: false,
                mentions_me: false,
            }),
        }
    }

    #[test]
    fn our_newest_message_decides_and_we_are_left_out() {
        let items = vec![
            own(Some("$1"), vec![user("@a:x", "Ava")]),
            own(Some("$2"), vec![user("@me:x", "Me"), user("@b:x", "Ben")]),
        ];
        let readers = latest_readers(&items, Some("@me:x")).expect("our message");
        assert_eq!(readers.event_id, "$2");
        assert_eq!(readers.users, vec![user("@b:x", "Ben")]);
        assert_eq!(latest_readers(&[], Some("@me:x")), None);
    }

    #[test]
    fn nothing_in_a_room_where_we_have_not_written() {
        let items = vec![
            event(Some("$1"), vec![user("@a:x", "Ava")]),
            event(Some("$2"), vec![user("@me:x", "Me"), user("@b:x", "Ben")]),
        ];
        assert_eq!(latest_readers(&items, Some("@me:x")), None);
        // Our join is no message of ours.
        let mut join = own(Some("$0"), Vec::new());
        if let ItemKind::Event(event) = &mut join.kind {
            event.category = EventCategory::Membership;
        }
        let items = [vec![join], items].concat();
        assert_eq!(latest_readers(&items, Some("@me:x")), None);
    }

    #[test]
    fn readers_past_our_message_have_seen_it() {
        let items = vec![
            event(Some("$1"), vec![user("@a:x", "Ava")]),
            own(Some("$2"), vec![user("@b:x", "Ben")]),
            event(Some("$3"), vec![user("@c:x", "Cy"), user("@me:x", "Me")]),
            // Still being sent: the last message with an ID decides.
            own(None, Vec::new()),
        ];
        let readers = latest_readers(&items, Some("@me:x")).expect("our message");
        assert_eq!(readers.event_id, "$2");
        assert_eq!(readers.users, vec![user("@c:x", "Cy"), user("@b:x", "Ben")]);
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
