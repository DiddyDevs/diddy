//! Inbox → Saved: the messages saved from the message menu, newest first. A
//! click on one shows it in its room; each can be removed from the list.
//! The list is the shared [`SavedStore`]; every message is loaded by id once
//! for its sender, time and text.

use std::collections::HashMap;

use diddy_core::{MessagePreview, SavedMessage};
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, Entity, FontWeight, Window, div, px};

use crate::components::{Avatar, Button, EmptyState, IconButton, h_flex, icon, skeleton, v_flex};
use crate::icons::Icon;
use crate::inbox_model::{
    SAVED_EMPTY_ON_PHONE, SAVED_EMPTY_TEXT, SAVED_EMPTY_TITLE, SAVED_EXPIRED, SAVED_GONE,
    SAVED_NOT_JOINED, saved_heading, saved_preview,
};
use crate::saved_store::{self, SavedStore};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs};
use crate::timeline_model::local_message_time_label;
use crate::views::page_kit::{
    Tone, error_state, list_card, list_row, note, page_body, page_column, page_header,
    skeleton_rows,
};
use crate::views::trust_mark;

type Key = (String, String);

pub struct SavedView {
    state: Entity<AppState>,
    store: Entity<SavedStore>,
    /// Messages loaded so far; `None` while on their way.
    previews: HashMap<Key, Option<MessagePreview>>,
    /// Why the last removal failed.
    notice: Option<String>,
}

impl SavedView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let store = saved_store::store(cx);
        cx.observe(&store, |this, _, cx| {
            this.load_previews(cx);
            cx.notify();
        })
        .detach();
        // Another device may have changed the list.
        store.update(cx, |store, cx| store.reload(cx));
        let mut view = Self {
            state,
            store,
            previews: HashMap::new(),
            notice: None,
        };
        view.load_previews(cx);
        view
    }

    /// Asks for every listed message that is not loaded or on its way.
    fn load_previews(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<Key> = self
            .store
            .read(cx)
            .list()
            .unwrap_or_default()
            .iter()
            .map(|item| (item.room_id.clone(), item.event_id.clone()))
            .filter(|key| !self.previews.contains_key(key))
            .collect();
        for key in wanted {
            self.previews.insert(key.clone(), None);
            let request = self
                .state
                .read(cx)
                .core()
                .message_preview(key.0.clone(), key.1.clone());
            cx.spawn(async move |this, cx| {
                let preview = match request.await {
                    Ok(preview) => Some(preview),
                    Err(err) => {
                        tracing::warn!("loading saved message {} failed: {err:#}", key.1);
                        Some(MessagePreview::Gone)
                    }
                };
                this.update(cx, |this, cx| {
                    this.previews.insert(key, preview);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn remove(&mut self, item: &SavedMessage, cx: &mut Context<Self>) {
        self.notice = None;
        let view = cx.weak_entity();
        let (room_id, event_id) = (item.room_id.clone(), item.event_id.clone());
        self.store.update(cx, |store, cx| {
            store.toggle(
                room_id,
                event_id,
                move |text, cx| {
                    view.update(cx, |this, cx| {
                        this.notice = Some(text);
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            )
        });
    }

    fn open(&mut self, item: &SavedMessage, cx: &mut Context<Self>) {
        let (room_id, event_id) = (item.room_id.clone(), item.event_id.clone());
        self.state
            .update(cx, |state, cx| state.open_event(room_id, event_id, cx));
    }

    fn render_item(
        &self,
        index: usize,
        item: &SavedMessage,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.read(cx);
        let room = state.rooms.iter().find(|room| room.id == item.room_id);
        let key = (item.room_id.clone(), item.event_id.clone());
        let preview = match room {
            // Only joined rooms are listed in `rooms`.
            None => Some(&MessagePreview::NotJoined),
            Some(_) => self.previews.get(&key).and_then(Option::as_ref),
        };
        let room_name = room.map_or_else(|| item.room_id.clone(), |room| room.title().to_owned());
        let is_direct = room.is_some_and(|room| room.is_direct);
        let (heading, time, text, sender) = match preview {
            None => (room_name, None, None, None),
            Some(MessagePreview::Found {
                sender_id,
                sender_name,
                timestamp_ms,
                body,
                ..
            }) => (
                saved_heading(Some(sender_name), &room_name, is_direct),
                Some(local_message_time_label(*timestamp_ms)),
                Some(saved_preview(&body.to_plain())),
                Some((sender_id.clone(), sender_name.clone())),
            ),
            Some(MessagePreview::Gone) => (
                room_name,
                None,
                Some(diddy_i18n::text(SAVED_GONE).to_owned()),
                None,
            ),
            Some(MessagePreview::Expired) => (
                room_name,
                None,
                Some(diddy_i18n::text(SAVED_EXPIRED).to_owned()),
                None,
            ),
            Some(MessagePreview::NotJoined) => (
                String::new(),
                None,
                Some(diddy_i18n::text(SAVED_NOT_JOINED).to_owned()),
                None,
            ),
        };
        let found = sender.is_some();
        let trust = match preview {
            Some(MessagePreview::Found { trust, .. }) => *trust,
            _ => None,
        };
        let avatar = match sender {
            Some((sender_id, sender_name)) => {
                let url = state
                    .profile(&sender_id)
                    .and_then(|profile| profile.avatar_url.clone());
                Avatar::new(sender_name)
                    .seed(sender_id)
                    .place_on_phone(crate::avatar_motion_model::AvatarPlace::Chat)
                    .image(url)
                    .size(px(32.))
                    .into_any_element()
            }
            None => div()
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.foreground.opacity(0.07))
                .child(icon(Icon::Bookmark, px(16.)))
                .into_any_element(),
        };
        let id = |what: &str| ElementId::NamedInteger(what.to_owned().into(), index as u64);
        let open_item = item.clone();
        let remove_item = item.clone();
        let content = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .when(!heading.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(font_size::BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(heading),
                        )
                        .children(time.map(|time| {
                            div()
                                .flex_none()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(time)
                        }))
                        .children(trust_mark::sign(id("saved-trust"), trust, theme)),
                )
            })
            .child(match text {
                Some(text) => div()
                    .text_size(fs(font_size::BODY))
                    .line_height(fs(19.))
                    .line_clamp(3)
                    .text_ellipsis()
                    .when(!found, |el| el.text_color(theme.muted_foreground))
                    .child(text)
                    .into_any_element(),
                // Still on its way.
                None => div()
                    .py(px(4.))
                    .child(skeleton(px(240.), px(10.), theme))
                    .into_any_element(),
            });
        let remove = IconButton::new(
            id("saved-remove"),
            Icon::Delete,
            diddy_i18n::t!("Remove from saved"),
        )
        .danger()
        .on_click(cx.listener(move |this, _, _, cx| this.remove(&remove_item, cx)));
        if found {
            list_row(id("saved"), theme)
                .items_start()
                .child(avatar)
                .child(content)
                .child(remove)
                .on_click(cx.listener(move |this, _, _, cx| this.open(&open_item, cx)))
                .into_any_element()
        } else {
            h_flex()
                .items_start()
                .p(px(8.))
                .gap(px(12.))
                .child(avatar)
                .child(content)
                .child(remove)
                .into_any_element()
        }
    }

    fn render_list(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(list) = store.list().map(<[SavedMessage]>::to_vec) else {
            return match store.error() {
                Some(error) if !store.is_loading() => error_state(
                    diddy_i18n::t!("Could not load the saved messages"),
                    error.to_owned(),
                    Button::new("saved-retry", diddy_i18n::t!("Retry"))
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |store, cx| store.reload(cx))
                        })),
                ),
                _ => skeleton_rows(4, theme).into_any_element(),
            };
        };
        if list.is_empty() {
            return EmptyState::new(
                Icon::Bookmark,
                diddy_i18n::text(SAVED_EMPTY_TITLE).to_owned(),
            )
            .text(
                diddy_i18n::text(if crate::state::on_phone(cx) {
                    SAVED_EMPTY_ON_PHONE
                } else {
                    SAVED_EMPTY_TEXT
                })
                .to_owned(),
            )
            .into_any_element();
        }
        list_card(theme)
            .children(
                list.iter()
                    .enumerate()
                    .map(|(index, item)| self.render_item(index, item, theme, cx)),
            )
            .into_any_element()
    }
}

impl Render for SavedView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let notice = self
            .notice
            .clone()
            .map(|text| note(Tone::Critical, &theme).child(text));
        let column = page_column()
            .gap(px(8.))
            .children(notice)
            .child(self.render_list(&theme, cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(page_header(
                Icon::Bookmark,
                diddy_i18n::t!("Saved messages"),
                None,
                cx,
            ))
            .child(page_body("saved-body").child(column))
    }
}
