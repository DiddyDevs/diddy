//! The menu of one room, opened by right-clicking it in the sidebar or from
//! the room header, and the settings dialog it leads to.

use diddy_core::NotificationLevel;
use gpui::prelude::*;
use gpui::{Context, Entity, Pixels, Point, SharedString, Window, div};

use super::room_settings::{RoomSettingsDialog, RoomSettingsEvent};
use crate::components::{Button, ContextMenu, Modal};
use crate::state::AppState;

/// The sidebar asks for the menu of a room, at the mouse position.
#[derive(Clone, Debug)]
pub struct RoomMenuRequest {
    pub room_id: String,
    pub position: Point<Pixels>,
}

/// Rendered by the workspace as one of its last children, so the menu and the
/// dialogs lie above everything else.
pub struct RoomMenu {
    state: Entity<AppState>,
    /// The room and window position of the open menu.
    open: Option<(String, Point<Pixels>)>,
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
            }
            // The check mark follows changes made on other devices.
            cx.notify();
        })
        .detach();
        Self {
            state,
            open: None,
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

    pub fn open(&mut self, room_id: String, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.open = Some((room_id, position));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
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

    fn context_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (room_id, position) = self.open.clone()?;
        let current = self
            .state
            .read(cx)
            .rooms
            .iter()
            .find(|room| room.id == room_id)?
            .notification_level;
        let view = cx.weak_entity();
        let dismiss = view.clone();
        let mut menu = ContextMenu::new(position, move |_, cx| {
            dismiss.update(cx, |this, cx| this.close(cx)).ok();
        })
        .item("Notifications", None, true, |_, _, _| {});
        for level in NotificationLevel::ALL {
            let view = view.clone();
            let room_id = room_id.clone();
            let check = (level == current).then(|| "✓".into());
            menu = menu.item(level.label(), check, false, move |_, _, cx| {
                view.update(cx, |this, cx| this.set_level(room_id.clone(), level, cx))
                    .ok();
            });
        }
        let menu = menu
            .separator()
            .item("Room settings…", None, false, move |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.open_settings(room_id.clone(), window, cx)
                })
                .ok();
            });
        Some(menu)
    }
}

impl Render for RoomMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = self.error.clone() {
            return Modal::new("room-menu-error", "Could not change the room")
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
        if let Some(dialog) = &self.settings {
            return dialog.clone().into_any_element();
        }
        match self.context_menu(cx) {
            Some(menu) => menu.into_any_element(),
            None => div().into_any_element(),
        }
    }
}

/// The room header's button for the same menu.
pub fn header_button(menu: &Entity<RoomMenu>, room_id: &str) -> Button {
    let menu = menu.clone();
    let room_id = room_id.to_owned();
    Button::new("room-menu", "⋯")
        .ghost()
        .on_click(move |event, _, cx| {
            menu.update(cx, |menu, cx| {
                menu.open(room_id.clone(), event.position(), cx)
            });
        })
}
