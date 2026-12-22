//! Inbox → Notifications: the messages that notified the user, newest first,
//! in runs of the same room, with the "All Notifications" / "Highlighted"
//! filter, "Mark as Read" per room and "Open" per message
//! (`app/pages/client/inbox/Notifications.tsx`).

use std::collections::HashSet;

use diddy_core::InboxNotification;
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, Entity, FontWeight, ScrollHandle, Window, div, px};

use crate::components::{Avatar, Button, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::inbox_model::{
    FeedRequest, FeedStatus, NO_NOTIFICATIONS, NO_NOTIFICATIONS_TEXT, NotificationGroup,
    NotificationList,
};
use crate::load_more_model::{Paging, remaining_below, should_load_more};
use crate::profile_model::name_color;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size};
use crate::timeline_model::local_message_time_label;
use crate::views::page_kit::{
    Tone, card, chip, field_label, note, page_body, page_column, page_header, pill, room_avatar,
    section_title,
};

pub struct NotificationsView {
    state: Entity<AppState>,
    list: NotificationList,
    scroll: ScrollHandle,
    /// Rooms whose "Mark as Read" is on its way.
    marking: HashSet<String>,
}

impl NotificationsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Profile(_))
        });
        let mut view = Self {
            state,
            list: NotificationList::default(),
            scroll: ScrollHandle::new(),
            marking: HashSet::new(),
        };
        let request = view.list.reload(false);
        view.send(request, cx);
        view
    }

    fn set_filter(&mut self, only_highlight: bool, cx: &mut Context<Self>) {
        if self.list.only_highlight() == only_highlight {
            return;
        }
        let request = self.list.reload(only_highlight);
        self.scroll.scroll_to_item(0);
        self.send(request, cx);
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.list.load_more() {
            self.send(request, cx);
        }
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.list.retry() {
            self.send(request, cx);
        }
    }

    fn send(&mut self, request: FeedRequest, cx: &mut Context<Self>) {
        let feed = self
            .state
            .read(cx)
            .core()
            .notifications_feed(request.from, request.only_highlight);
        let generation = request.generation;
        cx.spawn(async move |this, cx| {
            let result = feed.await.map_err(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                if this.list.apply(generation, result) {
                    if this.list.wants_more_now() {
                        this.load_more(cx);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn mark_read(&mut self, room_id: String, cx: &mut Context<Self>) {
        if !self.marking.insert(room_id.clone()) {
            return;
        }
        let request = self
            .state
            .read(cx)
            .core()
            .mark_rooms_read(vec![room_id.clone()]);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.marking.remove(&room_id);
                match result {
                    Ok(()) => this.list.mark_room_read(&room_id),
                    Err(err) => tracing::warn!("marking {room_id} as read failed: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open(&mut self, room_id: String, event_id: String, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.open_event(room_id, event_id, cx));
    }

    fn render_filter(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let only = self.list.only_highlight();
        v_flex()
            .gap(px(4.))
            .child(field_label(diddy_i18n::t!("Filter"), theme))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        chip(
                            "notifications-all",
                            diddy_i18n::t!("All Notifications"),
                            !only,
                            Tone::Success,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.set_filter(false, cx))),
                    )
                    .child(
                        chip(
                            "notifications-highlighted",
                            diddy_i18n::t!("Highlighted"),
                            only,
                            Tone::Success,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.set_filter(true, cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_item(
        &self,
        index: usize,
        item: &InboxNotification,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.read(cx);
        let profile = state.profile(&item.sender_id);
        let color = name_color(&item.sender_id, profile, theme);
        let avatar = profile.and_then(|profile| profile.avatar_url.clone());
        let (room_id, event_id) = (item.room_id.clone(), item.event_id.clone());
        card(theme)
            .gap(px(4.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Avatar::new(item.sender_name.clone())
                            .seed(item.sender_id.clone())
                            .image(avatar)
                            .person()
                            .size(px(32.)),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color)
                                    .child(item.sender_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(font_size::CAPTION))
                                    .text_color(theme.muted_foreground)
                                    .child(local_message_time_label(item.timestamp_ms)),
                            ),
                    )
                    .child(
                        Button::new(
                            ElementId::NamedInteger("notification-open".into(), index as u64),
                            diddy_i18n::t!("Open"),
                        )
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open(room_id.clone(), event_id.clone(), cx)
                        })),
                    ),
            )
            .child(
                div()
                    .pl(px(40.))
                    .text_size(px(font_size::BODY))
                    .child(item.body.to_plain()),
            )
            .into_any_element()
    }

    fn render_group(
        &self,
        index: usize,
        group: &NotificationGroup,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.read(cx);
        let room = state
            .rooms
            .iter()
            .find(|room| room.id == group.room_id)
            .cloned();
        let name = room
            .as_ref()
            .map_or_else(|| group.room_name.clone(), |room| room.title().to_owned());
        let marking = self.marking.contains(&group.room_id);
        let room_id = group.room_id.clone();
        let mark = group.unread.then(|| {
            pill(
                ElementId::NamedInteger("notifications-mark-read".into(), index as u64),
                theme,
            )
            .when(marking, |el| el.opacity(0.6))
            .child(icon(Icon::CheckTwice, px(14.)))
            .child(diddy_i18n::t!("Mark as Read"))
            .on_click(cx.listener(move |this, _, _, cx| this.mark_read(room_id.clone(), cx)))
        });
        let items: Vec<AnyElement> = self.list.items()[group.items.clone()]
            .iter()
            .enumerate()
            .map(|(row, item)| self.render_item(group.items.start + row, item, theme, cx))
            .collect();
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(room_avatar(room.as_ref(), &name, &group.room_id, theme))
                    .child(section_title(name).flex_1().min_w_0().truncate())
                    .children(mark),
            )
            .child(v_flex().gap(px(4.)).children(items))
            .into_any_element()
    }

    fn render_list(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let groups: Vec<AnyElement> = self
            .list
            .groups()
            .iter()
            .enumerate()
            .map(|(index, group)| self.render_group(index, group, theme, cx))
            .collect();
        let empty = groups.is_empty();
        let end: Option<AnyElement> = match self.list.status() {
            // More notifications load as the end of the list comes near.
            FeedStatus::Loading | FeedStatus::More => Some(
                h_flex()
                    .justify_center()
                    .py(px(24.))
                    .child(Spinner::new())
                    .into_any_element(),
            ),
            FeedStatus::End if empty => Some(
                card(theme)
                    .gap(px(8.))
                    .p(px(12.))
                    .child(diddy_i18n::text(NO_NOTIFICATIONS))
                    .child(
                        div()
                            .text_size(px(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::text(NO_NOTIFICATIONS_TEXT)),
                    )
                    .into_any_element(),
            ),
            FeedStatus::End => None,
            FeedStatus::Failed(error) => Some(
                note(Tone::Critical, theme)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Could not load the notifications")),
                    )
                    .child(error.clone())
                    .child(
                        h_flex().child(
                            Button::new("notifications-retry", diddy_i18n::t!("Retry"))
                                .secondary()
                                .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                        ),
                    )
                    .into_any_element(),
            ),
        };
        v_flex()
            .gap(px(20.))
            .children(groups)
            .children(end)
            .into_any_element()
    }
}

impl Render for NotificationsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let status = self.list.status();
        let paging = Paging {
            has_more: status == &FeedStatus::More,
            loading: status == &FeedStatus::Loading,
            failed: matches!(status, FeedStatus::Failed(_)),
        };
        let remaining = remaining_below(
            f32::from(self.scroll.offset().y),
            f32::from(self.scroll.max_offset().y),
        );
        if should_load_more(remaining, paging) {
            cx.defer_in(window, |this, _, cx| this.load_more(cx));
        }
        let column = page_column()
            .gap(px(20.))
            .child(self.render_filter(&theme, cx))
            .child(self.render_list(&theme, cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(page_header(
                Icon::Message,
                diddy_i18n::t!("Notification Messages"),
                cx,
            ))
            .child(
                page_body("notifications-body")
                    .track_scroll(&self.scroll)
                    .child(column),
            )
    }
}
