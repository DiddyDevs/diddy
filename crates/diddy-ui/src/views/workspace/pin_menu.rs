use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use diddy_core::MessagePreview;
use gpui::prelude::*;
use gpui::{
    Anchor, Bounds, FontWeight, Pixels, SharedString, Window, anchored, deferred, div, point, px,
};

use super::Workspace;
use super::header::record_bounds;
use crate::components::sheet::PopoverSheet;
use crate::components::{
    Avatar, Button, EmptyState, IconButton, IconButtonSize, h_flex, motion, skeleton, v_flex,
};
use crate::failed_action::FailedAction;
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::timeline_model::local_header_time_label;
use crate::views::trust_mark;

/// What the header knows about the selected room's pins.
#[derive(Default)]
pub(super) struct Pins {
    /// The room the pins below belong to.
    room_id: Option<String>,
    /// Pinned event ids, oldest pin first, as the room state lists them.
    ids: Vec<String>,
    /// The messages loaded so far; `Err` when loading failed.
    previews: HashMap<String, Result<MessagePreview, ()>>,
    /// The pop-out is open.
    open: bool,
    /// May change the pins (unpin).
    can_pin: bool,
    /// Where the Pin button was drawn last, for the pop-out to hang below.
    button: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The pop-out was open when the button was pressed: that press closed
    /// it, and the click must not open it again.
    was_open: bool,
}

impl Pins {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }
}

/// The pins in the order the pop-out lists them: the newest pin first.
pub fn pins_newest_first(ids: &[String]) -> Vec<&str> {
    ids.iter().rev().map(String::as_str).collect()
}

/// The Pin button shows while the room has pins, or while its pop-out is
/// open (after the last one was unpinned there).
pub fn shows_pin_button(pins: usize, open: bool) -> bool {
    pins > 0 || open
}

/// The text under a pinned message's sender, or `None` while it loads.
pub fn pin_body(preview: Option<&Result<MessagePreview, ()>>) -> Option<PinBody> {
    Some(match preview? {
        Ok(MessagePreview::Found { body, .. }) => PinBody::Text(body.to_plain()),
        Ok(MessagePreview::Gone) => PinBody::Note(diddy_i18n::t!("This message has been deleted")),
        Ok(MessagePreview::Expired) => PinBody::Note(diddy_i18n::t!(
            "This message is past the room's retention time"
        )),
        Ok(MessagePreview::NotJoined) | Err(()) => PinBody::Failed,
    })
}

/// What a pinned message's card shows below its sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinBody {
    Text(String),
    /// A quiet note in place of the text.
    Note(&'static str),
    Failed,
}

impl Workspace {
    /// Follows the selected room: its pins are read anew when it changes.
    pub(super) fn sync_pins(&mut self, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_room.clone();
        if selected == self.pins.room_id {
            return;
        }
        let button = self.pins.button.clone();
        self.pins = Pins {
            room_id: selected,
            button,
            ..Pins::default()
        };
        self.load_pins(cx);
    }

    /// Reads the selected room's pins again, and while the pop-out is open
    /// the messages not loaded yet.
    pub(super) fn load_pins(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.pins.room_id.clone() else {
            return;
        };
        let request = self.state.read(cx).core().pinned_events(room_id.clone());
        cx.spawn(async move |this, cx| match request.await {
            Ok(ids) => {
                this.update(cx, |this, cx| {
                    if this.pins.room_id.as_ref() != Some(&room_id) {
                        return;
                    }
                    this.pins.ids = ids.clone();
                    this.timeline.update(cx, |timeline, cx| {
                        timeline.set_pinned_ids(&room_id, ids, cx);
                    });
                    this.load_pin_previews(cx);
                    cx.notify();
                })
                .ok();
            }
            Err(err) => tracing::warn!("loading the pinned messages failed: {err:#}"),
        })
        .detach();
    }

    fn load_pin_previews(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.pins.room_id.clone().filter(|_| self.pins.open) else {
            return;
        };
        let missing: Vec<String> = self
            .pins
            .ids
            .iter()
            .filter(|id| !self.pins.previews.contains_key(*id))
            .cloned()
            .collect();
        for event_id in missing {
            let request = self
                .state
                .read(cx)
                .core()
                .message_preview(room_id.clone(), event_id.clone());
            let room_id = room_id.clone();
            cx.spawn(async move |this, cx| {
                let preview = request.await.map_err(|err| {
                    tracing::warn!("loading a pinned message failed: {err:#}");
                });
                this.update(cx, |this, cx| {
                    if this.pins.room_id.as_ref() == Some(&room_id) {
                        if let Ok(MessagePreview::Found { sender_id, .. }) = &preview {
                            let sender = sender_id.clone();
                            this.state
                                .update(cx, |state, cx| state.ensure_profile(&sender, cx));
                        }
                        this.pins.previews.insert(event_id, preview);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    pub(super) fn open_pins(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.pins.room_id.clone() else {
            return;
        };
        self.pins.open = true;
        // Read again: a message may have expired since.
        self.pins.previews.clear();
        self.load_pins(cx);
        let request = self.state.read(cx).core().room_permissions(room_id.clone());
        cx.spawn(async move |this, cx| {
            let can_pin = request.await.is_ok_and(|permissions| permissions.can_pin);
            this.update(cx, |this, cx| {
                if this.pins.room_id.as_ref() == Some(&room_id) {
                    this.pins.can_pin = can_pin;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn close_pins(&mut self, cx: &mut Context<Self>) {
        self.pins.open = false;
        cx.notify();
    }

    fn unpin(&mut self, event_id: String, cx: &mut Context<Self>) {
        let Some(room_id) = self.pins.room_id.clone() else {
            return;
        };
        let request = self
            .state
            .read(cx)
            .core()
            .set_pinned(room_id.clone(), event_id, false);
        cx.spawn(async move |this, cx| match request.await {
            Ok(ids) => {
                this.update(cx, |this, cx| this.pins_changed(&room_id, ids, cx))
                    .ok();
            }
            Err(err) => cx.update(|cx| FailedAction::Unpin.tell(&err, cx)),
        })
        .detach();
    }

    /// Takes the pins a change left in `room_id`. Not read anew from the
    /// room: its local state only learns of the change with the next sync.
    pub(super) fn pins_changed(&mut self, room_id: &str, ids: Vec<String>, cx: &mut Context<Self>) {
        if self.pins.room_id.as_deref() != Some(room_id) {
            return;
        }
        self.pins.ids = ids.clone();
        self.timeline.update(cx, |timeline, cx| {
            timeline.set_pinned_ids(room_id, ids, cx);
        });
        self.load_pin_previews(cx);
        cx.notify();
    }

    /// The Pin button with the number of pins at its top right, pressed while
    /// the pop-out is open; absent in a room without pins.
    pub(super) fn render_pin_button(
        &self,
        room_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let current = self.pins.room_id.as_deref() == Some(room_id);
        let count = if current { self.pins.ids.len() } else { 0 };
        let open = current && self.pins.open;
        if !shows_pin_button(count, open) {
            return None;
        }
        let theme = cx.theme();
        let badge = (count > 0).then(|| {
            h_flex()
                .h(fs(14.))
                .min_w(fs(14.))
                .px(px(3.))
                .justify_center()
                .rounded_full()
                .bg(theme.foreground.opacity(0.85))
                .text_color(theme.background)
                .text_size(fs(font_size::CAPTION2 - 1.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(count.to_string())
        });
        let button = IconButton::new("room-pins", Icon::Pin, diddy_i18n::t!("Pinned Messages"))
            .active(open)
            .badge(badge)
            .on_click({
                let this = cx.weak_entity();
                move |_, _, cx| {
                    this.update(cx, |this, cx| {
                        if std::mem::take(&mut this.pins.was_open) {
                            this.close_pins(cx);
                        } else {
                            this.open_pins(cx);
                        }
                    })
                    .ok();
                }
            });
        Some(
            div()
                .relative()
                .flex_none()
                .child(record_bounds(self.pins.button.clone()))
                .child(button)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, _, _| this.pins.was_open = open),
                ),
        )
    }

    /// The "Pinned Messages" pop-out below the Pin button.
    pub(super) fn render_pin_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.pins.open {
            return None;
        }
        let room_id = self.pins.room_id.clone()?;
        let theme = cx.theme().clone();
        let cards: Vec<_> = pins_newest_first(&self.pins.ids)
            .into_iter()
            .map(|event_id| self.render_pin_card(&room_id, event_id, &theme, cx))
            .collect();
        let empty = cards.is_empty().then(|| {
            EmptyState::new(Icon::Pin, diddy_i18n::t!("No Pinned Messages"))
                .text(diddy_i18n::t!(
                    "Users with sufficient power level can pin a message from its context menu."
                ))
                .compact()
        });
        if self.state.read(cx).phone {
            let this = cx.weak_entity();
            let content = v_flex()
                .min_h_0()
                .child(
                    div()
                        .flex_none()
                        .px(px(20.))
                        .pb(px(10.))
                        .text_size(px(20.))
                        .line_height(px(26.))
                        .font_weight(FontWeight::BOLD)
                        .child(diddy_i18n::t!("Pinned Messages")),
                )
                .child(
                    v_flex()
                        .id("pin-menu-list")
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(12.))
                        .gap(px(4.))
                        .pb(px(8.))
                        .children(cards)
                        .children(empty),
                );
            return Some(
                PopoverSheet::new("pin-menu-sheet", content, move |_, cx| {
                    this.update(cx, |this, cx| this.close_pins(cx)).ok();
                })
                .into_any_element(),
            );
        }
        let popover = v_flex()
            .id("pin-menu")
            .occlude()
            .w(px(440.).min(window.viewport_size().width - px(16.)))
            .max_h(px(560.))
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.rim)
            .bg(theme.menu)
            .text_color(theme.foreground)
            .shadow(theme.shadow_2())
            .child(
                h_flex()
                    .flex_none()
                    .min_h(px(44.))
                    .pl(px(16.))
                    .pr(px(6.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(fs(font_size::BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Pinned Messages")),
                    )
                    .child(
                        IconButton::new("pin-menu-close", Icon::Cross, diddy_i18n::t!("Close"))
                            .on_click({
                                let this = cx.weak_entity();
                                move |_, _, cx| {
                                    this.update(cx, |this, cx| this.close_pins(cx)).ok();
                                }
                            }),
                    ),
            )
            .child(
                v_flex()
                    .id("pin-menu-list")
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .gap(px(4.))
                    .pb(px(8.))
                    .children(cards)
                    .children(empty),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_pins(cx)));
        let button = self.pins.button.get()?;
        // Below the button, aligned to its end like the "⋮" menu.
        let corner = point(button.right(), button.bottom() + px(8.));
        Some(
            deferred(
                anchored()
                    .position(corner)
                    .anchor(Anchor::TopRight)
                    .snap_to_window_with_margin(px(8.))
                    .child(motion::appear(
                        popover,
                        "pin-menu-appears",
                        motion::QUICK,
                        motion::From::Above,
                    )),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// One pinned message: sender, time, Open and unpin, then its text.
    fn render_pin_card(
        &self,
        room_id: &str,
        event_id: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let preview = self.pins.previews.get(event_id);
        let body = pin_body(preview);
        let sender = match preview {
            Some(Ok(MessagePreview::Found {
                sender_id,
                sender_name,
                timestamp_ms,
                trust,
                ..
            })) => Some((
                sender_id.clone(),
                sender_name.clone(),
                *timestamp_ms,
                *trust,
            )),
            _ => None,
        };
        let (open_room, open_event) = (room_id.to_owned(), event_id.to_owned());
        let unpin_event = event_id.to_owned();
        let open = Button::new(
            SharedString::from(format!("pin-open-{event_id}")),
            diddy_i18n::t!("Open"),
        )
        .ghost()
        .on_click(cx.listener(move |this, _, _, cx| {
            let (room_id, event_id) = (open_room.clone(), open_event.clone());
            this.close_pins(cx);
            this.state
                .update(cx, |state, cx| state.open_event(room_id, event_id, cx));
        }));
        let options = h_flex()
            .flex_none()
            .gap(px(4.))
            .child(open)
            .when(self.pins.can_pin, |el| {
                el.child(
                    IconButton::new(
                        SharedString::from(format!("pin-unpin-{event_id}")),
                        Icon::Cross,
                        diddy_i18n::t!("Unpin"),
                    )
                    .size(IconButtonSize::Small)
                    .danger()
                    .on_click({
                        let this = cx.weak_entity();
                        move |_, _, cx| {
                            this.update(cx, |this, cx| this.unpin(unpin_event.clone(), cx))
                                .ok();
                        }
                    }),
                )
            });
        let avatar_url = sender
            .as_ref()
            .and_then(|(id, ..)| self.state.read(cx).profile(id))
            .and_then(|profile| profile.avatar_url.clone());
        let top = match sender {
            Some((sender_id, name, timestamp_ms, trust)) => h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(12.))
                .child(
                    Avatar::new(name.clone())
                        .seed(sender_id)
                        .image(avatar_url)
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
                                .text_size(fs(font_size::BODY))
                                .font_weight(FontWeight::BOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(local_header_time_label(timestamp_ms)),
                        )
                        .children(trust_mark::sign(
                            SharedString::from(format!("pin-trust-{event_id}")).into(),
                            trust,
                            theme,
                        )),
                ),
            None => h_flex().flex_1(),
        };
        let body = body.map(|body| match body {
            PinBody::Text(text) => div()
                .w_full()
                .min_w_0()
                .text_size(fs(font_size::BODY))
                .line_clamp(3)
                .text_ellipsis()
                .child(text),
            PinBody::Note(note) => div()
                .text_size(fs(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child(note),
            PinBody::Failed => div()
                .text_size(fs(font_size::BODY))
                .text_color(theme.danger)
                .child(diddy_i18n::t!("Failed to load message!")),
        });
        let loading = body.is_none().then(|| skeleton(px(160.), px(12.), theme));
        v_flex()
            .flex_none()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .rounded(radius::SMALL)
            .bg(theme.foreground.opacity(0.05))
            .child(
                h_flex()
                    .gap(px(12.))
                    .justify_between()
                    .child(top)
                    .child(options),
            )
            .children(body)
            .children(loading)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_pin_comes_first() {
        let ids = ["$old".to_owned(), "$mid".to_owned(), "$new".to_owned()];
        assert_eq!(pins_newest_first(&ids), ["$new", "$mid", "$old"]);
    }

    #[test]
    fn the_button_needs_a_pin_or_its_open_pop_out() {
        assert!(!shows_pin_button(0, false));
        assert!(shows_pin_button(2, false));
        // Unpinning the last one keeps the button under the open pop-out.
        assert!(shows_pin_button(0, true));
    }

    #[test]
    fn cards_say_what_became_of_the_message() {
        assert_eq!(pin_body(None), None);
        let found = Ok(MessagePreview::Found {
            sender_id: "@a:x".into(),
            sender_name: "Anna".into(),
            timestamp_ms: 0,
            body: diddy_core::PreviewText::Written("Hello".into()),
            trust: None,
        });
        assert_eq!(pin_body(Some(&found)), Some(PinBody::Text("Hello".into())));
        assert_eq!(
            pin_body(Some(&Ok(MessagePreview::Gone))),
            Some(PinBody::Note("This message has been deleted"))
        );
        assert_eq!(
            pin_body(Some(&Ok(MessagePreview::NotJoined))),
            Some(PinBody::Failed)
        );
        assert_eq!(pin_body(Some(&Err(()))), Some(PinBody::Failed));
    }
}
