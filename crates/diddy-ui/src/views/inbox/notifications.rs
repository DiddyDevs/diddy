//! Inbox → Notifications: the messages that notified the user, newest first,
//! in runs of the same room, with the "All" / "Highlighted" filter and "Mark
//! as Read" per room; a click on a message shows it in its room. While it is
//! on screen it follows the unread counts and asks for what is new.

use std::collections::HashSet;

use diddy_core::{InboxNotification, RoomSummary};
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, Entity, FontWeight, Point, ScrollHandle, Task, Window, div, px};
use web_time::Instant;

use crate::components::bounce::bounce;
use crate::components::{Avatar, Button, EmptyState, SegmentedControl, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::inbox_model::{
    FeedRequest, FeedStatus, NO_NOTIFICATIONS, NO_NOTIFICATIONS_TEXT, NotificationGroup,
    NotificationList, new_notifications, notification_room_indices, refresh_wait,
    unread_fingerprint,
};
use crate::load_more_model::{Paging, remaining_below, should_load_more};
use crate::profile_model::name_color;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs};
use crate::timeline_model::local_header_time_label;
use crate::views::page_kit::{
    Tone, error_state, list_card, list_row, note, page_body, page_column, page_header, pill,
    room_avatar, section_title, skeleton_rows,
};
use crate::views::timeline::floats::float_chip;
use crate::views::trust_mark;

pub struct NotificationsView {
    state: Entity<AppState>,
    list: NotificationList,
    scroll: ScrollHandle,
    /// Rooms whose "Mark as Read" is on its way.
    marking: HashSet<String>,
    /// The page is on screen, so it is kept current.
    shown: bool,
    /// [`unread_fingerprint`] as the page last saw it.
    unread: u64,
    refreshed_at: Option<Instant>,
    /// Waits to send the next refresh.
    refresh_timer: Option<Task<()>>,
}

impl NotificationsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this: &mut Self, _, cx| {
            this.unread_changed(cx);
            cx.notify();
        })
        .detach();
        // A new message in any room changes its counts without the above.
        cx.subscribe(&state, |this, _, change: &StateChange, cx| {
            if *change == StateChange::RoomActivity {
                this.unread_changed(cx);
            }
        })
        .detach();
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Profile(_))
        });
        let unread = unread_fingerprint(&state.read(cx).rooms);
        let mut view = Self {
            state,
            list: NotificationList::default(),
            scroll: ScrollHandle::new(),
            marking: HashSet::new(),
            shown: true,
            unread,
            refreshed_at: None,
            refresh_timer: None,
        };
        let request = view.list.reload(false);
        view.send(request, cx);
        view
    }

    /// Says whether the page is on screen. Coming back, it asks for what is new.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        self.refresh_timer = None;
        if !shown {
            return;
        }
        self.unread = unread_fingerprint(&self.state.read(cx).rooms);
        if !self.list.is_loaded() {
            self.retry(cx);
        }
        self.refresh(cx);
    }

    fn unread_changed(&mut self, cx: &mut Context<Self>) {
        if !self.shown {
            return;
        }
        let unread = unread_fingerprint(&self.state.read(cx).rooms);
        if unread != self.unread {
            self.unread = unread;
            self.refresh_soon(cx);
        }
    }

    /// Refreshes after a moment. A refresh that already waits covers this one too.
    fn refresh_soon(&mut self, cx: &mut Context<Self>) {
        if !self.shown || self.refresh_timer.is_some() {
            return;
        }
        let wait = refresh_wait(self.refreshed_at.map(|at| at.elapsed()));
        self.refresh_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.refresh_timer = None;
                this.refresh(cx);
            })
            .ok();
        }));
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.list.refresh() {
            self.refreshed_at = Some(Instant::now());
            self.send(request, cx);
        }
    }

    fn at_top(&self) -> bool {
        f32::from(self.scroll.offset().y) > -1.
    }

    fn show_waiting(&mut self, cx: &mut Context<Self>) {
        self.list.show_waiting();
        if self.list.wants_refresh() {
            self.refresh_soon(cx);
        }
        cx.notify();
    }

    fn set_filter(&mut self, only_highlight: bool, cx: &mut Context<Self>) {
        if self.list.only_highlight() == only_highlight {
            return;
        }
        let request = self.list.reload(only_highlight);
        self.refresh_timer = None;
        self.scroll.set_offset(Point::default());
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
        let (generation, refresh) = (request.generation, request.refresh);
        cx.spawn(async move |this, cx| {
            let result = feed.await.map_err(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                let wanted = if refresh {
                    let at_top = this.at_top();
                    this.list.apply_refresh(generation, result, at_top)
                } else {
                    this.list.apply(generation, result)
                };
                if wanted {
                    if this.list.wants_more_now() {
                        this.load_more(cx);
                    }
                    cx.notify();
                }
                if this.list.wants_refresh() {
                    this.refresh_soon(cx);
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

    fn render_filter(&self, cx: &mut Context<Self>) -> SegmentedControl {
        let view = cx.weak_entity();
        SegmentedControl::new(
            "notifications-filter",
            vec![
                diddy_i18n::t!("All").into(),
                diddy_i18n::t!("Highlighted").into(),
            ],
            usize::from(self.list.only_highlight()),
        )
        .on_select(move |index, _, cx| {
            view.update(cx, |this, cx| this.set_filter(index == 1, cx))
                .ok();
        })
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
        let jump = h_flex()
            .flex_none()
            .gap(px(4.))
            .invisible()
            .group_hover("notification", |el| el.visible())
            .text_size(fs(font_size::CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .child(diddy_i18n::t!("Jump"))
            .child(icon(Icon::ArrowRight, px(14.)));
        list_row(
            ElementId::NamedInteger("notification".into(), index as u64),
            theme,
        )
        .group("notification")
        .items_start()
        .child(
            Avatar::new(item.sender_name.clone())
                .seed(item.sender_id.clone())
                .place_on_phone(crate::avatar_motion_model::AvatarPlace::Chat)
                .image(avatar)
                .size(px(32.)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(font_size::BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(item.sender_name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(local_header_time_label(item.timestamp_ms)),
                        )
                        .children(trust_mark::sign(
                            ElementId::NamedInteger("notification-trust".into(), index as u64),
                            item.trust,
                            theme,
                        ))
                        .child(div().flex_1())
                        .child(jump),
                )
                .child(
                    div()
                        .text_size(fs(font_size::BODY))
                        .line_height(fs(19.))
                        .line_clamp(3)
                        .text_ellipsis()
                        .child(item.body.to_plain()),
                ),
        )
        .on_click(
            cx.listener(move |this, _, _, cx| this.open(room_id.clone(), event_id.clone(), cx)),
        )
        .into_any_element()
    }

    fn render_group(
        &self,
        index: usize,
        group: &NotificationGroup,
        room_index: Option<usize>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.read(cx);
        let room = room_index.map(|index| &state.rooms[index]);
        let name = room.map_or(group.room_name.as_str(), RoomSummary::title);
        let avatar = room_avatar(room, name, &group.room_id, 20., theme);
        let name = name.to_owned();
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
                    .min_h(fs(28.))
                    .gap(px(8.))
                    .child(avatar)
                    .child(section_title(name))
                    .child(div().flex_1())
                    .children(mark),
            )
            .child(list_card(theme).children(items))
            .into_any_element()
    }

    fn render_list(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let groups = self.list.groups();
        let rooms = &self.state.read(cx).rooms;
        let indices = notification_room_indices(&groups, rooms.iter().map(|room| room.id.as_str()));
        let groups: Vec<AnyElement> = groups
            .iter()
            .zip(indices)
            .enumerate()
            .map(|(index, (group, room))| self.render_group(index, group, room, theme, cx))
            .collect();
        let empty = groups.is_empty();
        let retry = |cx: &mut Context<Self>| {
            Button::new("notifications-retry", diddy_i18n::t!("Retry"))
                .secondary()
                .on_click(cx.listener(|this, _, _, cx| this.retry(cx)))
        };
        let end: Option<AnyElement> = match self.list.status() {
            // More notifications load as the end of the list comes near.
            FeedStatus::Loading | FeedStatus::More => {
                Some(skeleton_rows(if empty { 5 } else { 2 }, theme).into_any_element())
            }
            FeedStatus::End if empty => Some(
                EmptyState::new(
                    Icon::CheckTwice,
                    diddy_i18n::text(NO_NOTIFICATIONS).to_owned(),
                )
                .text(diddy_i18n::text(NO_NOTIFICATIONS_TEXT).to_owned())
                .into_any_element(),
            ),
            FeedStatus::End => None,
            FeedStatus::Failed(error) if empty => Some(error_state(
                diddy_i18n::t!("Could not load the notifications"),
                error.clone(),
                retry(cx),
            )),
            FeedStatus::Failed(error) => Some(
                note(Tone::Critical, theme)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Could not load the notifications")),
                    )
                    .child(error.clone())
                    .child(h_flex().child(retry(cx)))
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
        let waiting = self.list.waiting();
        let at_top = self.at_top();
        if waiting > 0 && at_top {
            // Scrolled up by hand: the new ones belong there now.
            cx.defer_in(window, |this, _, cx| this.show_waiting(cx));
        }
        let new_ones = (waiting > 0 && !at_top).then(|| {
            h_flex()
                .absolute()
                .top(px(12.))
                .left_0()
                .right_0()
                .justify_center()
                .child(float_chip(
                    "new-notifications",
                    Icon::ArrowTop,
                    new_notifications(waiting),
                    true,
                    cx.listener(|this, _, _, cx| {
                        this.scroll.set_offset(Point::default());
                        this.show_waiting(cx);
                    }),
                    &theme,
                ))
        });
        let phone = crate::state::on_phone(cx);
        // Beside the title there is no room for it on a phone.
        let filter = phone.then(|| {
            h_flex()
                .justify_center()
                .pb(px(16.))
                .child(self.render_filter(cx))
        });
        let column = page_column()
            .children(filter)
            .child(self.render_list(&theme, cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                page_header(
                    Icon::MessageUnread,
                    diddy_i18n::t!("Notifications"),
                    None,
                    cx,
                )
                .when(!phone, |header| header.child(self.render_filter(cx))),
            )
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(bounce(
                        "notifications-body-ends",
                        self.scroll.clone(),
                        page_body("notifications-body")
                            .track_scroll(&self.scroll)
                            .child(column),
                    ))
                    // Over the list, which it must not push down.
                    .children(new_ones),
            )
    }
}
