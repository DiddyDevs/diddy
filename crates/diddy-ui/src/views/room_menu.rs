//! What the menu of a room offers about notifications and settings, and the
//! dialogs those entries open. The sidebar and the room header build their
//! menus with [`notification_items`] and [`settings_item`].

use diddy_core::NotificationLevel;
use gpui::prelude::*;
use gpui::{App, Context, Entity, SharedString, Window, div};

use super::room_settings::{RoomSettingsDialog, RoomSettingsEvent};
use crate::components::{Button, ContextMenu, Modal};
use crate::icons::Icon;
use crate::state::AppState;

/// Rendered by the workspace as one of its last children, so its dialogs lie
/// above everything else.
pub struct RoomMenu {
    state: Entity<AppState>,
    settings: Option<Entity<RoomSettingsDialog>>,
    /// Why the last change failed.
    error: Option<SharedString>,
}

impl RoomMenu {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, state, cx| {
            // Leaving the room or signing out closes its settings.
            let gone = this.settings.as_ref().is_some_and(|dialog| {
                let room_id = dialog.read(cx).room_id();
                !state.read(cx).rooms.iter().any(|room| room.id == room_id)
            });
            if gone {
                this.settings = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            state,
            settings: None,
            error: None,
        }
    }

    fn open_settings(&mut self, room_id: String, window: &mut Window, cx: &mut Context<Self>) {
        // The dialog takes the keyboard; closing it gives it back.
        let previous = window.focused(cx);
        let dialog = cx.new(|cx| RoomSettingsDialog::new(room_id, window, cx));
        cx.subscribe_in(
            &dialog,
            window,
            move |this, _, event: &RoomSettingsEvent, window, cx| match event {
                RoomSettingsEvent::Close => {
                    this.settings = None;
                    if let Some(previous) = &previous {
                        previous.focus(window, cx);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        self.settings = Some(dialog);
        cx.notify();
    }

    fn set_level(&mut self, room_id: String, level: NotificationLevel, cx: &mut Context<Self>) {
        let request = self
            .state
            .read(cx)
            .core()
            .set_room_notification_level(room_id, level);
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                tracing::warn!("setting the notification level failed: {err:#}");
                this.update(cx, |this, cx| {
                    this.error = Some(format!("{err:#}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

impl Render for RoomMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = self.error.clone() {
            return Modal::new("room-menu-error", "Could not change notifications")
                .child(error)
                .footer(
                    Button::new("room-menu-error-close", "Close")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        match &self.settings {
            Some(dialog) => dialog.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }
}

/// Appends a "Notifications" heading and the four levels, the room's current
/// one checked.
pub fn notification_items(
    menu: ContextMenu,
    view: &Entity<RoomMenu>,
    room_id: &str,
    cx: &App,
) -> ContextMenu {
    let current = AppState::global(cx)
        .read(cx)
        .rooms
        .iter()
        .find(|room| room.id == room_id)
        .map(|room| room.notification_level);
    let mut menu = menu.item("Notifications", None, true, |_, _, _| {});
    for level in NotificationLevel::ALL {
        let view = view.clone();
        let room_id = room_id.to_owned();
        menu = menu
            .item(level.label(), None, false, move |_, _, cx| {
                view.update(cx, |view, cx| view.set_level(room_id.clone(), level, cx));
            })
            .checked(current == Some(level));
    }
    menu
}

/// Appends the entry that opens the room settings dialog.
pub fn settings_item(menu: ContextMenu, view: &Entity<RoomMenu>, room_id: &str) -> ContextMenu {
    let view = view.clone();
    let room_id = room_id.to_owned();
    menu.item_with_icon("Room settings…", Icon::Setting, move |_, window, cx| {
        view.update(cx, |view, cx| {
            view.open_settings(room_id.clone(), window, cx)
        });
    })
}
