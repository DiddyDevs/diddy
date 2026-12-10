//! A presence picker intended to be mounted by the sidebar footer.

use std::time::{Duration, Instant};

use diddy_core::Presence;
use gpui::prelude::*;
use gpui::{Entity, EventEmitter, FontWeight, SharedString, Window, div, px};

use super::{Button, InputEvent, TextInput, h_flex, v_flex};
use crate::theme::ActiveTheme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusMenuEvent {
    PresenceSelected(Presence),
    StatusMessageChanged(String),
    ClearStatus,
    /// "Settings…" was chosen. Linux and Windows have no menu bar to reach
    /// them from, and the shortcut is not discoverable.
    OpenSettings,
    /// "Connections…" was chosen: the account switcher.
    OpenConnections,
}

/// A compact status popover. Its owner handles emitted events and calls Core.
pub struct StatusMenu {
    selected: Presence,
    message: Entity<TextInput>,
}

impl EventEmitter<StatusMenuEvent> for StatusMenu {}

impl StatusMenu {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        selected: Presence,
        status_message: Option<&str>,
    ) -> Self {
        let message = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Set a status message")
                .default_value(status_message.unwrap_or_default())
        });
        cx.subscribe_in(
            &message,
            window,
            |_this, input, event: &InputEvent, _, cx| {
                if *event == InputEvent::Change {
                    let value = input.read(cx).value().to_owned();
                    cx.emit(StatusMenuEvent::StatusMessageChanged(value));
                    cx.notify();
                }
            },
        )
        .detach();
        Self { selected, message }
    }
}

impl Render for StatusMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let options = [
            (Presence::Online, "Online", theme.success),
            (Presence::Idle, "Idle", theme.warning),
            (Presence::DoNotDisturb, "Do Not Disturb", theme.danger),
            (Presence::Invisible, "Invisible", theme.muted_foreground),
        ];
        v_flex()
            .w(px(260.))
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.foreground)
            .shadow_lg()
            .child(
                div()
                    .px_1()
                    .pb_1()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Set your status"),
            )
            .children(options.into_iter().map(|(presence, label, color)| {
                let selected = presence == self.selected;
                h_flex()
                    .id(SharedString::from(format!("presence-{label}")))
                    .h(px(32.))
                    .gap_2()
                    .px_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = presence;
                        cx.emit(StatusMenuEvent::PresenceSelected(presence));
                        cx.notify();
                    }))
                    .child(div().size(px(9.)).rounded_full().bg(color))
                    .child(div().text_sm().child(label))
            }))
            .child(
                div()
                    .mt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Status message"),
            )
            .child(self.message.clone())
            .child(
                Button::new("clear-status", "Clear status")
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.message
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.emit(StatusMenuEvent::ClearStatus);
                    })),
            )
            .child(
                v_flex()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_1()
                    .child(
                        Button::new("open-connections", "Connections…")
                            .ghost()
                            .on_click(
                                cx.listener(|_, _, _, cx| {
                                    cx.emit(StatusMenuEvent::OpenConnections)
                                }),
                            ),
                    )
                    .child(Button::new("open-settings", "Settings…").ghost().on_click(
                        cx.listener(|_, _, _, cx| cx.emit(StatusMenuEvent::OpenSettings)),
                    )),
            )
    }
}

/// Tracks inactivity for a UI window. Call [`record_input`](Self::record_input)
/// for each window input event, then poll [`update`](Self::update) on a timer;
/// the returned value is the new idle state to pass to `Core::set_idle`.
#[derive(Clone, Debug)]
pub struct IdleTracker {
    timeout: Duration,
    last_input: Instant,
    idle: bool,
}

impl IdleTracker {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            last_input: Instant::now(),
            idle: false,
        }
    }

    pub fn record_input(&mut self, now: Instant) -> Option<bool> {
        self.last_input = now;
        if self.idle {
            self.idle = false;
            Some(false)
        } else {
            None
        }
    }

    pub fn update(&mut self, now: Instant) -> Option<bool> {
        if !self.idle && now.duration_since(self.last_input) >= self.timeout {
            self.idle = true;
            Some(true)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactivity_changes_only_when_threshold_or_input_state_changes() {
        let start = Instant::now();
        let mut tracker = IdleTracker {
            timeout: Duration::from_secs(5),
            last_input: start,
            idle: false,
        };
        assert_eq!(tracker.update(start + Duration::from_secs(4)), None);
        assert_eq!(tracker.update(start + Duration::from_secs(5)), Some(true));
        assert_eq!(tracker.update(start + Duration::from_secs(8)), None);
        assert_eq!(
            tracker.record_input(start + Duration::from_secs(9)),
            Some(false)
        );
        assert_eq!(tracker.update(start + Duration::from_secs(13)), None);
        assert_eq!(tracker.update(start + Duration::from_secs(14)), Some(true));
    }
}
