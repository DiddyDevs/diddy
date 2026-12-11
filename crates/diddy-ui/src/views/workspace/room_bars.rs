//! The bars that stand in place of the composer: "This room has been replaced
//! and is no longer active." with a button to the new room, and "You do not
//! have permission to post in this room". Drawn like the previous client's
//! `RoomTombstone` and `RoomInputPlaceholder`.

use std::time::Duration;

use diddy_core::room_access::{JOIN_FAILED_MESSAGE, NO_PERMISSION_MESSAGE, via_servers};
use diddy_core::{ComposerAccess, ComposerSlot, Tombstone, composer_slot};
use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, SharedString, div, px};

use super::Workspace;
use crate::components::{Button, h_flex, v_flex};
use crate::theme::{ActiveTheme as _, font_size};

/// How often the access of the open room is read again; it is only a look at
/// what the core already knows, but a sync can change it.
const REFRESH: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) enum JoinState {
    #[default]
    Idle,
    Joining,
    Failed(SharedString),
    /// Joined, with the room's ID.
    Joined(String),
}

#[derive(Default)]
pub(super) struct RoomBars {
    room: Option<String>,
    access: Option<ComposerAccess>,
    join: JoinState,
}

impl Workspace {
    /// Starts the periodic refresh; call once after creating the workspace.
    pub(super) fn init_room_bars(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                if this
                    .update(cx, |this, cx| this.refresh_room_access(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        self.refresh_room_access(cx);
    }

    /// Follows the selected room: what is known of another room is dropped.
    pub(super) fn sync_room_bars(&mut self, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_room.clone();
        if self.room_bars.room != selected {
            self.room_bars = RoomBars {
                room: selected,
                ..RoomBars::default()
            };
            self.refresh_room_access(cx);
        }
    }

    fn refresh_room_access(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_bars.room.clone() else {
            return;
        };
        let request = self.state.read(cx).core().composer_access(room_id.clone());
        cx.spawn(async move |this, cx| {
            let Ok(access) = request.await else { return };
            this.update(cx, |this, cx| {
                if this.room_bars.room.as_deref() == Some(room_id.as_str())
                    && this.room_bars.access.as_ref() != Some(&access)
                {
                    this.room_bars.access = Some(access);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Joins the room that replaced this one.
    fn join_replacement(&mut self, current: String, replacement: String, cx: &mut Context<Self>) {
        if matches!(self.room_bars.join, JoinState::Joining) {
            return;
        }
        self.room_bars.join = JoinState::Joining;
        let request = self
            .state
            .read(cx)
            .core()
            .join_room_at(diddy_core::RoomAddress {
                target: replacement.clone(),
                via: via_servers(&current, &replacement),
            });
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.room_bars.room.as_deref() != Some(current.as_str()) {
                    return;
                }
                this.room_bars.join = match result {
                    Ok(room_id) => JoinState::Joined(room_id),
                    Err(err) => {
                        tracing::warn!("joining the replacement room failed: {err:#}");
                        JoinState::Failed(JOIN_FAILED_MESSAGE.into())
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The bar that replaces the composer, if the room needs one.
    pub(super) fn render_room_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let bar = match composer_slot(self.room_bars.access.as_ref()) {
            ComposerSlot::Composer => return None,
            ComposerSlot::ReadOnly => h_flex()
                .justify_center()
                .p(px(8.))
                .child(
                    div()
                        .text_size(px(font_size::CALLOUT))
                        .child(NO_PERMISSION_MESSAGE),
                )
                .into_any_element(),
            ComposerSlot::Replaced(tombstone) => self.replaced_bar(&tombstone, cx),
        };
        Some(
            v_flex()
                .flex_none()
                .px(px(32.))
                .pb(px(28.))
                .child(
                    v_flex()
                        .min_h(px(52.))
                        .justify_center()
                        .rounded(crate::theme::radius::CARD)
                        .bg(theme.surface_variant)
                        .border_1()
                        .border_color(theme.foreground.opacity(0.10))
                        .child(bar),
                )
                .into_any_element(),
        )
    }

    fn replaced_bar(&self, tombstone: &Tombstone, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let current = self.room_bars.room.clone().unwrap_or_default();
        let replacement = tombstone.replacement_room_id.clone();
        let joined_already = replacement
            .as_ref()
            .is_some_and(|id| self.state.read(cx).rooms.iter().any(|room| &room.id == id));
        let joined = match &self.room_bars.join {
            JoinState::Joined(id) => Some(id.clone()),
            _ if joined_already => replacement.clone(),
            _ => None,
        };
        let error = match &self.room_bars.join {
            JoinState::Failed(message) => Some(message.clone()),
            _ => None,
        };
        let action: Option<AnyElement> = match (joined, replacement) {
            (Some(room_id), _) => Some(
                div()
                    .id("tombstone-open")
                    .h(px(32.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(crate::theme::radius::CONTROL)
                    .bg(theme.success)
                    .text_color(theme.primary_foreground)
                    .text_size(px(font_size::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .child("Open New Room")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state
                            .update(cx, |state, cx| state.reveal_room(room_id.clone(), cx));
                    }))
                    .into_any_element(),
            ),
            (None, Some(replacement)) => {
                let joining = matches!(self.room_bars.join, JoinState::Joining);
                Some(
                    Button::new("tombstone-join", "Join New Room")
                        .primary()
                        .loading(joining)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.join_replacement(current.clone(), replacement.clone(), cx)
                        }))
                        .into_any_element(),
                )
            }
            (None, None) => None,
        };
        h_flex()
            .gap(px(24.))
            .py(px(12.))
            .pl(px(20.))
            .pr(px(12.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(font_size::CALLOUT))
                            .child(tombstone.message().to_owned()),
                    )
                    .children(error.map(|message| {
                        div()
                            .text_size(px(font_size::CAPTION))
                            .text_color(theme.danger)
                            .child(message)
                    })),
            )
            .children(action)
            .into_any_element()
    }
}
