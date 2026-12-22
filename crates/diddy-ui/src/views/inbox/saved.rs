//! Inbox → Saved: the messages saved from the message menu, newest first,
//! each with "Open" and "Remove from saved" (`app/pages/client/inbox/Saved.tsx`).
//! The list is the shared [`SavedStore`]; every message is loaded by id once
//! for its sender, time and text.

use std::collections::HashMap;

use diddy_core::{MessagePreview, SavedMessage};
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, Entity, FontWeight, Window, div, px};

use crate::components::{Button, Spinner, h_flex, v_flex};
use crate::icons::Icon;
use crate::inbox_model::{
    SAVED_EMPTY_TEXT, SAVED_EMPTY_TITLE, SAVED_EXPIRED, SAVED_GONE, SAVED_LOADING,
    SAVED_NOT_JOINED, saved_heading, saved_preview,
};
use crate::saved_store::{self, SavedStore};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size};
use crate::timeline_model::local_message_time_label;
use crate::views::page_kit::{Tone, card, hero, note, page_body, page_column, page_header};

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
        let (heading, time, text, missing) = match preview {
            None => (
                room_name,
                None,
                diddy_i18n::text(SAVED_LOADING).to_owned(),
                false,
            ),
            Some(MessagePreview::Found {
                sender_name,
                timestamp_ms,
                body,
                ..
            }) => (
                saved_heading(Some(sender_name), &room_name, is_direct),
                Some(local_message_time_label(*timestamp_ms)),
                saved_preview(&body.to_plain()),
                false,
            ),
            Some(MessagePreview::Gone) => (
                room_name,
                None,
                diddy_i18n::text(SAVED_GONE).to_owned(),
                true,
            ),
            Some(MessagePreview::Expired) => (
                room_name,
                None,
                diddy_i18n::text(SAVED_EXPIRED).to_owned(),
                true,
            ),
            Some(MessagePreview::NotJoined) => (
                String::new(),
                None,
                diddy_i18n::text(SAVED_NOT_JOINED).to_owned(),
                true,
            ),
        };
        let id = |what: &str| ElementId::NamedInteger(what.to_owned().into(), index as u64);
        let open_item = item.clone();
        let remove_item = item.clone();
        card(theme)
            .gap(px(8.))
            .when(!heading.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(heading),
                        )
                        .children(time.map(|time| {
                            div()
                                .flex_none()
                                .text_size(px(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(time)
                        })),
                )
            })
            .child(
                div()
                    .text_size(px(font_size::BODY))
                    .when(missing, |el| el.text_color(theme.muted_foreground))
                    .child(text),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .when(!missing && preview.is_some(), |el| {
                        el.child(
                            Button::new(id("saved-open"), diddy_i18n::t!("Open"))
                                .primary()
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.open(&open_item, cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new(id("saved-remove"), diddy_i18n::t!("Remove from saved"))
                            .secondary()
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove(&remove_item, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_list(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(list) = store.list().map(<[SavedMessage]>::to_vec) else {
            return match store.error() {
                Some(error) if !store.is_loading() => note(Tone::Critical, theme)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Could not load the saved messages")),
                    )
                    .child(error.to_owned())
                    .child(
                        h_flex().child(
                            Button::new("saved-retry", diddy_i18n::t!("Retry"))
                                .secondary()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.reload(cx))
                                })),
                        ),
                    )
                    .into_any_element(),
                _ => h_flex()
                    .justify_center()
                    .py(px(32.))
                    .child(Spinner::new())
                    .into_any_element(),
            };
        };
        if list.is_empty() {
            return hero(
                Icon::Bookmark,
                diddy_i18n::text(SAVED_EMPTY_TITLE),
                diddy_i18n::text(SAVED_EMPTY_TEXT),
                theme,
            );
        }
        v_flex()
            .gap(px(4.))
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
            .child(page_header(Icon::Bookmark, diddy_i18n::t!("Saved"), cx))
            .child(page_body("saved-body").child(column))
    }
}
