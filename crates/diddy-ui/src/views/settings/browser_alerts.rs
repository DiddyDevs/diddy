//! The group of Settings → Notifications for the notifications of a browser.

use gpui::prelude::*;
use gpui::{AnyElement, App, Context};

use super::SettingsView;
use super::cells::{Cell, Cells};
use super::kit::{self, Tone, button, card, error_line, row};
use super::rows::switch_cell;
use crate::browser_alerts_model::{Offer, note};
use crate::browser_notifications;
use crate::components::Toggle;
use crate::theme::ActiveTheme as _;

impl SettingsView {
    /// The group on a computer, empty where there is nothing to offer.
    pub(super) fn browser_alert_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(offer) = browser_notifications::offer(cx) else {
            return Vec::new();
        };
        let text = note(offer);
        let mut section = vec![match offer {
            Offer::Ask => {
                let allow = button(
                    "browser-alerts-allow",
                    diddy_i18n::t!("Allow"),
                    Tone::Primary,
                    |_, _, cx| browser_notifications::ask(cx),
                );
                card(
                    cx,
                    vec![row(
                        cx,
                        diddy_i18n::t!("Allow notifications"),
                        Some(text.into()),
                        Some(allow.into_any_element()),
                    )],
                )
            }
            Offer::Push { on } => {
                let switch =
                    Toggle::new("browser-push", diddy_i18n::t!("When Diddy is closed"), on)
                        .disabled(browser_notifications::switching(cx))
                        .on_change(|on, _, cx| browser_notifications::set_push(on, cx));
                card(
                    cx,
                    vec![row(
                        cx,
                        diddy_i18n::t!("When Diddy is closed"),
                        Some(text.into()),
                        Some(switch.into_any_element()),
                    )],
                )
            }
            Offer::Blocked | Offer::AddToHomeScreen => kit::hint(cx, text),
        }];
        section.extend(browser_notifications::failure(cx).map(|error| error_line(cx, error)));
        section
    }

    /// The group on a phone.
    pub(super) fn browser_alert_cells(&self, cx: &App) -> Option<Cells> {
        let offer = browser_notifications::offer(cx)?;
        let cells = match offer {
            Offer::Ask => Cells::new().cell(
                Cell::new(
                    "browser-alerts-allow",
                    diddy_i18n::t!("Allow notifications"),
                )
                .color(cx.theme().primary)
                .on_press(|_, _, cx| browser_notifications::ask(cx)),
            ),
            Offer::Push { on } => Cells::new().cell(switch_cell(
                "browser-push",
                diddy_i18n::t!("When Diddy is closed"),
                on,
                browser_notifications::switching(cx),
                |on, _, cx| browser_notifications::set_push(on, cx),
            )),
            Offer::Blocked | Offer::AddToHomeScreen => Cells::new(),
        };
        let failure = browser_notifications::failure(cx).map(Into::into);
        Some(cells.note(note(offer)).error(failure))
    }
}
