use std::rc::Rc;
use web_time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, NaiveDateTime};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, SharedString, Window, div, px,
};

use super::date_time_picker::{OnPick, PickerScrolls, date_columns, time_columns, value_chip};
use crate::components::{Button, Modal, focus, h_flex, v_flex};
use crate::jump_to_time_model::{
    clamp_choice, date_label, earliest, picked_minute, presets, time_label,
};
use crate::send_later_model::PickerRange;
use crate::settings;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

pub enum JumpToTimeEvent {
    /// The server found this event at or after the chosen time.
    Open {
        room_id: String,
        event_id: String,
    },
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerKind {
    Date,
    Time,
}

pub struct JumpToTimeDialog {
    state: Entity<AppState>,
    room_id: String,
    /// When the dialog opened: the latest moment it offers.
    opened_at: u64,
    /// When the room was created, once read.
    created_ms: Option<u64>,
    /// The chosen moment, in milliseconds since the epoch.
    value: u64,
    open_picker: Option<PickerKind>,
    scrolls: PickerScrolls,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<JumpToTimeEvent> for JumpToTimeDialog {}

impl JumpToTimeDialog {
    pub fn new(state: Entity<AppState>, room_id: String, cx: &mut Context<Self>) -> Self {
        let now = now_ms();
        // The room's creation is the earliest moment to offer.
        let request = state.read(cx).core().room_intro(room_id.clone());
        cx.spawn(async move |this, cx| {
            let created = match request.await {
                Ok(info) => info.created_ms,
                Err(err) => {
                    tracing::debug!("Could not read when the room was created: {err:#}");
                    None
                }
            };
            this.update(cx, |this, cx| {
                this.created_ms = created;
                this.value = clamp_choice(this.value, created, this.opened_at);
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            state,
            room_id,
            opened_at: now,
            created_ms: None,
            value: now,
            open_picker: None,
            scrolls: Default::default(),
            busy: false,
            error: None,
        }
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    fn set_value(&mut self, at: u64, cx: &mut Context<Self>) {
        self.value = clamp_choice(at, self.created_ms, self.opened_at);
        self.error = None;
        cx.notify();
    }

    fn pick(&mut self, picked: NaiveDateTime, cx: &mut Context<Self>) {
        if let Some(at) = picked_minute(picked, &Local) {
            self.set_value(at, cx);
        }
    }

    fn toggle_picker(&mut self, kind: PickerKind, cx: &mut Context<Self>) {
        self.open_picker = (self.open_picker != Some(kind)).then_some(kind);
        self.scrolls = PickerScrolls::default();
        cx.notify();
    }

    fn range(&self) -> Option<PickerRange> {
        PickerRange::new(
            earliest(self.created_ms, self.opened_at),
            self.opened_at,
            self.value,
            &Local,
        )
    }

    fn on_pick(cx: &mut Context<Self>) -> OnPick {
        let this = cx.entity();
        Rc::new(move |picked: NaiveDateTime, cx: &mut App| {
            this.update(cx, |this, cx| this.pick(picked, cx))
        })
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let room_id = self.room_id.clone();
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let request = self
            .state
            .read(cx)
            .core()
            .event_at(room_id.clone(), self.value);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    // Gone elsewhere meanwhile, by a notification: stay there.
                    Ok(_) if !this.state.read(cx).is_still_asked(ticket) => {
                        cx.emit(JumpToTimeEvent::Cancel)
                    }
                    Ok(event_id) => cx.emit(JumpToTimeEvent::Open { room_id, event_id }),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn picker(&self, hour24: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let kind = self.open_picker?;
        let range = self.range()?;
        let on_pick = Self::on_pick(cx);
        Some(match kind {
            PickerKind::Date => date_columns(range, &self.scrolls, on_pick, cx),
            PickerKind::Time => time_columns(range, hour24, &self.scrolls, on_pick, cx),
        })
    }
}

/// A small grey title above a part of the dialog.
fn caption(text: &'static str, cx: &App) -> gpui::Div {
    div()
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

impl Render for JumpToTimeDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hour24 = settings::hour24(cx);
        let this = cx.entity();
        let open_picker = self.open_picker;

        let picker_chip = |id: &'static str, label: String, kind: PickerKind, cx: &App| {
            let this = this.clone();
            value_chip(id, label, open_picker == Some(kind), cx).on_click(move |_, _, cx| {
                this.update(cx, |this, cx| this.toggle_picker(kind, cx));
            })
        };
        let time = v_flex()
            .gap(px(4.))
            .child(caption(diddy_i18n::t!("Time"), cx))
            .child(picker_chip(
                "jump-to-time-time",
                time_label(self.value, hour24, &Local),
                PickerKind::Time,
                cx,
            ));
        let date = v_flex()
            .gap(px(4.))
            .child(caption(diddy_i18n::t!("Date"), cx))
            .child(picker_chip(
                "jump-to-time-date",
                date_label(self.value, &Local),
                PickerKind::Date,
                cx,
            ));

        let value = self.value;
        let preset_chips: Vec<_> = presets(self.opened_at, self.created_ms, &Local)
            .into_iter()
            .map(|(preset, at)| {
                let this = this.clone();
                let selected = value == at;
                let chip = div()
                    .id(("jump-to-time-preset", preset as usize))
                    .h(fs(28.))
                    .when(crate::state::on_phone(cx), |el| {
                        el.h_auto()
                            .min_h(px(crate::phone_model::TOUCH_TARGET))
                            .max_w_full()
                    })
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .text_size(fs(font_size::BODY))
                    .when(selected, |el| {
                        el.bg(theme.primary_container)
                            .text_color(theme.primary_on_container)
                    })
                    .when(!selected, |el| {
                        el.bg(theme.surface_variant)
                            .hover(|el| el.bg(theme.list_hover))
                    })
                    .child(preset.label());
                focus::control(chip, &theme)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.set_value(at, cx));
                    })
            })
            .collect();

        let close = {
            let this = this.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                this.update(cx, |_, cx| cx.emit(JumpToTimeEvent::Cancel));
            }
        };

        Modal::new("jump-to-time", diddy_i18n::t!("Jump to Time"))
            .width(px(420.))
            .on_close(close)
            .child(
                v_flex()
                    .gap(px(16.))
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(h_flex().gap(px(12.)).child(time).child(date))
                            .children(self.picker(hour24, cx)),
                    )
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(caption(diddy_i18n::t!("Preset"), cx))
                            .child(h_flex().flex_wrap().gap(px(8.)).children(preset_chips)),
                    )
                    .children(self.error.clone().map(|message| {
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.danger)
                            .child(message)
                    })),
            )
            .footer({
                let this = this.clone();
                Button::new("jump-to-time-open", diddy_i18n::t!("Open Timeline"))
                    .primary()
                    .loading(self.busy)
                    .on_click(move |_, _, cx| this.update(cx, |this, cx| this.submit(cx)))
            })
    }
}
