//! Send Later: the dialog that picks a time for the text in the composer, and
//! the bar above the composer that lists what is scheduled in the room. Drawn
//! like the previous client's `SendLaterDialog` and `ScheduledMessagesBar`
//! (`features/room/send-later`).
//!
//! The wording and the rules are in `diddy_core::scheduled` and
//! `send_later_model`; this is the layout and the clicks.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local, Timelike};
use diddy_core::scheduled::{
    MAX_AHEAD_MS, MIN_LEAD_MS, SendAtCheck, check_send_at, count_label, route_explanation,
};
use diddy_core::{Route, RoutePreview, ScheduledDraft, ScheduledRow};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, ScrollHandle, SharedString, Window, div,
    px,
};

use crate::components::{Button, Modal, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::send_later_model::{
    PickerRange, QuickPick, days_in_month, default_custom_time, format_send_at, hour_12, picked_ms,
    quick_picks, send_at_parts,
};
use crate::settings;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, radius};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

// ---------------------------------------------------------------------------
// The dialog
// ---------------------------------------------------------------------------

pub enum SendLaterEvent {
    /// The user picked a time; the owner of the composer schedules the text
    /// and answers with [`SendLaterDialog::finish`].
    Schedule {
        send_at_ms: u64,
        prefer_local: bool,
    },
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerKind {
    Date,
    Time,
}

pub struct SendLaterDialog {
    state: Entity<AppState>,
    room_id: String,
    /// When the dialog opened: the quick picks are worded relative to it.
    opened_at: u64,
    picks: Vec<QuickPick>,
    custom_ms: u64,
    prefer_local: bool,
    busy: bool,
    error: Option<SharedString>,
    preview: Option<RoutePreview>,
    preview_generation: u64,
    open_picker: Option<PickerKind>,
    scrolls: [ScrollHandle; 5],
}

impl EventEmitter<SendLaterEvent> for SendLaterDialog {}

impl SendLaterDialog {
    pub fn new(state: Entity<AppState>, room_id: String, cx: &mut Context<Self>) -> Self {
        let now = now_ms();
        let mut this = Self {
            state,
            room_id,
            opened_at: now,
            picks: quick_picks(now, &Local),
            custom_ms: default_custom_time(now, &Local),
            prefer_local: false,
            busy: false,
            error: None,
            preview: None,
            preview_generation: 0,
            open_picker: None,
            scrolls: Default::default(),
        };
        this.refresh_preview(cx);
        this
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// The scheduling is over: the dialog closes on success; on a failure it
    /// stays and shows why.
    pub fn finish(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = error.map(Into::into);
        cx.notify();
    }

    /// Asks which way a message at the picked time would take.
    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_generation += 1;
        let generation = self.preview_generation;
        let request = self.state.read(cx).core().schedule_route_preview(
            self.room_id.clone(),
            self.custom_ms,
            self.prefer_local,
        );
        cx.spawn(async move |this, cx| {
            let preview = request.await.ok();
            this.update(cx, |this, cx| {
                if this.preview_generation == generation {
                    this.preview = preview;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_custom(&mut self, at_ms: u64, cx: &mut Context<Self>) {
        if self.custom_ms != at_ms {
            self.custom_ms = at_ms;
            self.preview = None;
            self.refresh_preview(cx);
        }
        cx.notify();
    }

    fn schedule(&mut self, at_ms: u64, cx: &mut Context<Self>) {
        if self.busy || check_send_at(at_ms, now_ms()) != SendAtCheck::Ok {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.emit(SendLaterEvent::Schedule {
            send_at_ms: at_ms,
            prefer_local: self.prefer_local,
        });
        cx.notify();
    }

    fn toggle_picker(&mut self, kind: PickerKind, cx: &mut Context<Self>) {
        self.open_picker = (self.open_picker != Some(kind)).then_some(kind);
        cx.notify();
    }

    fn range(&self) -> Option<PickerRange> {
        PickerRange::new(
            self.opened_at + MIN_LEAD_MS,
            self.opened_at + MAX_AHEAD_MS,
            self.custom_ms,
            &Local,
        )
    }

    /// Applies a change of the picker: the new local date and time.
    fn pick(&mut self, picked: chrono::NaiveDateTime, cx: &mut Context<Self>) {
        if let Some(at) = picked_ms(picked, &Local) {
            self.set_custom(at, cx);
        }
    }
}

const CHIP_HEIGHT: f32 = 28.;

/// A chip of a picker column: the selected one is tinted, the ones outside
/// the range are greyed out and ignore clicks.
fn chip(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    disabled: bool,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme().clone();
    div()
        .id(id)
        .h(px(CHIP_HEIGHT))
        .flex_none()
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .text_size(px(font_size::BODY))
        .when(selected, |el| {
            el.bg(theme.primary_container)
                .text_color(theme.primary_on_container)
        })
        .when(disabled, |el| el.opacity(0.4))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .when(!selected, |el| el.hover(move |el| el.bg(theme.list_hover)))
        })
        .child(label)
}

use gpui::App;

impl SendLaterDialog {
    /// One scrollable column of chips with its title.
    fn column(
        &self,
        title: &'static str,
        scroll: &ScrollHandle,
        chips: Vec<gpui::Stateful<gpui::Div>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap(px(4.))
            .child(
                div()
                    .px(px(8.))
                    .text_size(px(font_size::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(
                div()
                    .id(title)
                    .h(px(200.))
                    .rounded(px(8.))
                    .bg(theme.surface_variant.opacity(0.5))
                    .track_scroll(scroll)
                    .overflow_y_scroll()
                    .child(v_flex().p(px(8.)).gap(px(4.)).children(chips)),
            )
            .into_any_element()
    }

    fn date_picker(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let range = self.range()?;
        let value = range.value;
        let this = cx.entity();
        let days = (1..=days_in_month(value.year(), value.month()))
            .map(|day| {
                let this = this.clone();
                chip(
                    ("day", day as usize),
                    day.to_string(),
                    day == value.day(),
                    range.day_disabled(day),
                    cx,
                )
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.pick(range.with_day(day), cx));
                })
            })
            .collect();
        let months = (1..=12u32)
            .map(|month| {
                let this = this.clone();
                chip(
                    ("month", month as usize),
                    month_name(month).to_owned(),
                    month == value.month(),
                    range.month_disabled(month),
                    cx,
                )
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| {
                        this.pick(range.with_month_and_year(month, range.value.year()), cx)
                    });
                })
            })
            .collect();
        let years = range
            .year_range()
            .map(|year| {
                let this = this.clone();
                chip(
                    ("year", usize::try_from(year).unwrap_or(0)),
                    year.to_string(),
                    year == value.year(),
                    false,
                    cx,
                )
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| {
                        this.pick(range.with_month_and_year(range.value.month(), year), cx)
                    });
                })
            })
            .collect();
        let [day_scroll, month_scroll, year_scroll, ..] = self.scrolls.clone();
        day_scroll.scroll_to_item(value.day() as usize - 1);
        month_scroll.scroll_to_item(value.month() as usize - 1);
        year_scroll.scroll_to_item(
            usize::try_from(value.year() - *range.year_range().start()).unwrap_or(0),
        );
        Some(
            h_flex()
                .gap(px(8.))
                .child(self.column("Day", &day_scroll, days, cx))
                .child(self.column("Month", &month_scroll, months, cx))
                .child(self.column("Year", &year_scroll, years, cx))
                .into_any_element(),
        )
    }

    fn time_picker(&mut self, hour24_clock: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let range = self.range()?;
        let value = range.value;
        let this = cx.entity();
        let hours = if hour24_clock {
            (0..24u32).collect::<Vec<_>>()
        } else {
            [12u32].into_iter().chain(1..12).collect()
        };
        let hour_chips = hours
            .iter()
            .map(|&hour| {
                let this = this.clone();
                let shown = if hour24_clock {
                    hour
                } else {
                    hour_12(value.hour())
                };
                let pm = value.hour() >= 12;
                let hour24 = if hour24_clock {
                    hour
                } else {
                    hour % 12 + if pm { 12 } else { 0 }
                };
                chip(
                    ("hour", hour as usize),
                    format!("{hour:02}"),
                    hour == shown,
                    range.hour_disabled(hour24),
                    cx,
                )
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| {
                        let picked = if hour24_clock {
                            range.with_hour(hour)
                        } else {
                            range.with_hour_12(hour)
                        };
                        this.pick(picked, cx)
                    });
                })
            })
            .collect();
        let minute_chips = (0..60u32)
            .map(|minute| {
                let this = this.clone();
                chip(
                    ("minute", minute as usize),
                    format!("{minute:02}"),
                    minute == value.minute(),
                    range.minute_disabled(minute),
                    cx,
                )
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.pick(range.with_minute(minute), cx));
                })
            })
            .collect();
        let [.., hour_scroll, minute_scroll] = self.scrolls.clone();
        let selected_hour = hours
            .iter()
            .position(|&hour| {
                if hour24_clock {
                    hour == value.hour()
                } else {
                    hour == hour_12(value.hour())
                }
            })
            .unwrap_or(0);
        hour_scroll.scroll_to_item(selected_hour);
        minute_scroll.scroll_to_item(value.minute() as usize);
        let mut row = h_flex()
            .gap(px(8.))
            .child(self.column("Hour", &hour_scroll, hour_chips, cx))
            .child(self.column("Minutes", &minute_scroll, minute_chips, cx));
        if !hour24_clock {
            let period = |pm: bool, label: &'static str, cx: &mut Context<Self>| {
                let this = this.clone();
                chip(
                    ("period", usize::from(pm)),
                    label.to_owned(),
                    (value.hour() >= 12) == pm,
                    range.period_disabled(pm),
                    cx,
                )
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.pick(range.with_period(pm), cx));
                })
            };
            let chips = vec![period(false, "AM", cx), period(true, "PM", cx)];
            let theme = cx.theme().clone();
            row = row.child(
                v_flex()
                    .gap(px(4.))
                    .child(
                        div()
                            .px(px(8.))
                            .text_size(px(font_size::CAPTION))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child("Period"),
                    )
                    .child(
                        div()
                            .rounded(px(8.))
                            .bg(theme.surface_variant.opacity(0.5))
                            .child(v_flex().p(px(8.)).gap(px(4.)).children(chips)),
                    ),
            );
        }
        Some(row.into_any_element())
    }
}

fn month_name(month: u32) -> &'static str {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("")
}

impl Render for SendLaterDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hour24 = settings::current(cx).hour24_clock;
        let opened = self.opened_at;
        let check = check_send_at(self.custom_ms, now_ms());
        let (day_label, time_label) = send_at_parts(self.custom_ms, opened, hour24, &Local);
        let this = cx.entity();

        let busy = self.busy;
        let open_picker = self.open_picker;
        let picks: Vec<_> = self
            .picks
            .clone()
            .into_iter()
            .map(|pick| {
                let this = this.clone();
                h_flex()
                    .id(("quick-pick", pick.id as usize))
                    .h(px(40.))
                    .px(px(12.))
                    .gap(px(8.))
                    .justify_between()
                    .rounded(radius::CONTROL)
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(theme.secondary_line)
                    .text_size(px(font_size::BODY))
                    .when(!busy, |el| {
                        el.cursor_pointer().hover(|el| el.bg(theme.secondary_hover))
                    })
                    .when(busy, |el| el.opacity(0.5))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(icon(Icon::RecentClock, px(16.)))
                            .child(div().font_weight(FontWeight::MEDIUM).child(pick.id.label())),
                    )
                    .child(
                        div()
                            .text_size(px(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(format_send_at(pick.at_ms, opened, hour24, &Local)),
                    )
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.schedule(pick.at_ms, cx));
                    })
            })
            .collect();

        let value_chip = |id: &'static str, label: String, kind: PickerKind| {
            let this = this.clone();
            let open = open_picker == Some(kind);
            h_flex()
                .id(id)
                .h(px(32.))
                .px(px(12.))
                .gap(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme.surface_variant_line)
                .text_size(px(font_size::BODY))
                .cursor_pointer()
                .when(open, |el| el.bg(theme.list_hover))
                .hover(|el| el.bg(theme.list_hover))
                .child(label)
                .child(icon(Icon::ChevronBottom, px(12.)))
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| this.toggle_picker(kind, cx));
                })
        };

        let picker = match open_picker {
            Some(PickerKind::Date) => self.date_picker(cx),
            Some(PickerKind::Time) => self.time_picker(hour24, cx),
            None => None,
        };

        let route_box = {
            let explanation = self.preview.map(|preview| {
                (
                    preview,
                    route_explanation(preview.choice, preview.max_delay_ms),
                )
            });
            v_flex()
                .gap(px(4.))
                .p(px(12.))
                .rounded(px(12.))
                .bg(theme.surface_variant)
                .children(match explanation {
                    Some((preview, text)) => {
                        let server = preview.choice.route == Route::Server;
                        let switch_label = if self.prefer_local {
                            "Let the server send it instead"
                        } else {
                            "Send from this device instead"
                        };
                        let offer_switch = preview.server_possible || self.prefer_local;
                        let this = this.clone();
                        vec![
                            h_flex()
                                .gap(px(8.))
                                .child(icon(
                                    if server { Icon::Server } else { Icon::Monitor },
                                    px(16.),
                                ))
                                .child(
                                    div()
                                        .text_size(px(font_size::CAPTION))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(text.title),
                                )
                                .into_any_element(),
                            div()
                                .text_size(px(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(text.text)
                                .into_any_element(),
                            div()
                                .when(offer_switch, |el| {
                                    el.child(
                                        div()
                                            .id("send-later-route")
                                            .px(px(10.))
                                            .h(px(24.))
                                            .flex()
                                            .items_center()
                                            .rounded_full()
                                            .bg(theme.secondary)
                                            .text_size(px(font_size::CAPTION))
                                            .cursor_pointer()
                                            .hover(|el| el.bg(theme.secondary_hover))
                                            .child(switch_label)
                                            .on_click(move |_, _, cx| {
                                                this.update(cx, |this, cx| {
                                                    this.prefer_local = !this.prefer_local;
                                                    this.preview = None;
                                                    this.refresh_preview(cx);
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                })
                                .into_any_element(),
                        ]
                    }
                    None => vec![Spinner::new().size(px(16.)).into_any_element()],
                })
                .child(
                    div()
                        .text_size(px(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child("Text messages only: attachments cannot be scheduled."),
                )
        };

        Modal::new("send-later", "Send Later")
            .width(px(420.))
            .on_close({
                let this = this.clone();
                move |_, _, cx| this.update(cx, |_, cx| cx.emit(SendLaterEvent::Cancel))
            })
            .child(v_flex().gap(px(8.)).children(picks))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(font_size::CAPTION))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child("Pick date and time"),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(value_chip("send-later-date", day_label, PickerKind::Date))
                            .child(value_chip("send-later-time", time_label, PickerKind::Time))
                            .child(div().flex_1())
                            .child({
                                let this = this.clone();
                                let at = self.custom_ms;
                                Button::new("send-later-schedule", "Schedule")
                                    .primary()
                                    .loading(self.busy)
                                    .disabled(check != SendAtCheck::Ok)
                                    .on_click(move |_, _, cx| {
                                        this.update(cx, |this, cx| this.schedule(at, cx));
                                    })
                            }),
                    )
                    .children(picker)
                    .children(check.message().map(|message| {
                        div()
                            .text_size(px(font_size::CAPTION))
                            .text_color(theme.danger)
                            .child(message)
                    }))
                    .children(self.error.clone().map(|message| {
                        div()
                            .text_size(px(font_size::CAPTION))
                            .text_color(theme.danger)
                            .child(message)
                    })),
            )
            .child(route_box)
            .footer({
                let this = this.clone();
                Button::new("send-later-cancel", "Cancel")
                    .ghost()
                    .on_click(move |_, _, cx| {
                        this.update(cx, |_, cx| cx.emit(SendLaterEvent::Cancel))
                    })
            })
    }
}

// ---------------------------------------------------------------------------
// The bar above the composer
// ---------------------------------------------------------------------------

pub enum ScheduledBarEvent {
    /// A scheduled message was taken back: its text goes into the composer.
    Edit(ScheduledDraft),
}

impl EventEmitter<ScheduledBarEvent> for ScheduledBar {}

/// "1 scheduled message" above the composer, with edit, send now and cancel
/// for each message.
pub struct ScheduledBar {
    state: Entity<AppState>,
    room_id: Option<String>,
    rows: Vec<ScheduledRow>,
    open: bool,
    /// The row an action is running for.
    busy: Option<String>,
    error: Option<SharedString>,
    generation: u64,
}

/// How often the list is read again; it is only a look at what the core
/// already knows.
const REFRESH: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum RowAction {
    Edit,
    SendNow,
    Cancel,
}

impl ScheduledBar {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            state,
            room_id: None,
            rows: Vec::new(),
            open: false,
            busy: None,
            error: None,
            generation: 0,
        }
    }

    /// The room on screen changed.
    pub fn set_room(&mut self, room_id: Option<String>, cx: &mut Context<Self>) {
        if self.room_id == room_id {
            return;
        }
        self.room_id = room_id;
        self.rows.clear();
        self.open = false;
        self.error = None;
        self.refresh(cx);
        cx.notify();
    }

    /// Reads the list again, e.g. after a message was scheduled.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        let request = self
            .state
            .read(cx)
            .core()
            .scheduled_messages(room_id.clone());
        cx.spawn(async move |this, cx| {
            let Ok(rows) = request.await else { return };
            this.update(cx, |this, cx| {
                if this.generation == generation
                    && this.room_id.as_deref() == Some(room_id.as_str())
                    && this.rows != rows
                {
                    this.rows = rows;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn act(&mut self, key: String, action: RowAction, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(key.clone());
        self.error = None;
        let core = self.state.read(cx).core().clone();
        let edit = matches!(action, RowAction::Edit);
        let (cancel_or_send, take) = match action {
            RowAction::Edit => (None, Some(core.take_scheduled_for_edit(key.clone()))),
            RowAction::SendNow => (Some(core.send_scheduled_now(key.clone())), None),
            RowAction::Cancel => (Some(core.cancel_scheduled(key.clone())), None),
        };
        cx.spawn(async move |this, cx| {
            let mut draft = None;
            let result = match (cancel_or_send, take) {
                (Some(request), _) => request.await,
                (None, Some(request)) => request.await.map(|taken| draft = Some(taken)),
                (None, None) => Ok(()),
            };
            this.update(cx, |this, cx| {
                this.busy = None;
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}").into());
                } else if let Some(draft) = draft.filter(|_| edit) {
                    cx.emit(ScheduledBarEvent::Edit(draft));
                }
                this.refresh(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for ScheduledBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(next) = self.rows.first() else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let hour24 = settings::current(cx).hour24_clock;
        let now = now_ms();
        let this = cx.entity();
        let header = {
            let this = this.clone();
            h_flex()
                .id("scheduled-bar-toggle")
                .px(px(12.))
                .py(px(4.))
                .gap(px(8.))
                .cursor_pointer()
                .child(icon(Icon::RecentClock, px(16.)))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(font_size::BODY))
                        .font_weight(FontWeight::BOLD)
                        .child(count_label(self.rows.len())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .when(!self.open, |el| {
                            el.child(format!(
                                "Next: {}",
                                format_send_at(next.send_at_ms, now, hour24, &Local)
                            ))
                        }),
                )
                .child(icon(
                    if self.open {
                        Icon::ChevronBottom
                    } else {
                        Icon::ChevronTop
                    },
                    px(16.),
                ))
                .on_click(move |_, _, cx| {
                    this.update(cx, |this, cx| {
                        this.open = !this.open;
                        cx.notify();
                    });
                })
        };
        let rows = self.open.then(|| {
            v_flex()
                .px(px(8.))
                .pb(px(8.))
                .children(self.rows.iter().map(|row| {
                    let busy = self.busy.as_deref() == Some(row.key.as_str());
                    let mut detail = format!(
                        "{} · {}",
                        format_send_at(row.send_at_ms, now, hour24, &Local),
                        row.route.label()
                    );
                    if row.encrypted_ahead {
                        detail.push_str(" · encrypted now");
                    }
                    if !row.own {
                        detail.push_str(" · scheduled on another device");
                    }
                    let action_button =
                        |id: &'static str, glyph: Icon, tip: &'static str, action: RowAction| {
                            let this = this.clone();
                            let key = row.key.clone();
                            div()
                                .id((id, row.send_at_ms as usize))
                                .size(px(28.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .cursor_pointer()
                                .hover(|el| el.bg(theme.list_hover))
                                .tooltip(move |_, cx| crate::components::Tooltip::text(tip, cx))
                                .child(icon(glyph, px(16.)))
                                .on_click(move |_, _, cx| {
                                    this.update(cx, |this, cx| this.act(key.clone(), action, cx));
                                })
                        };
                    h_flex()
                        .gap(px(8.))
                        .px(px(4.))
                        .py(px(4.))
                        .border_t_1()
                        .border_color(theme.surface_variant_line)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().text_size(px(font_size::BODY)).child(
                                    if row.preview.is_empty() {
                                        "Message".to_owned()
                                    } else {
                                        row.preview.clone()
                                    },
                                ))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(font_size::CAPTION))
                                        .text_color(theme.muted_foreground)
                                        .child(detail),
                                ),
                        )
                        .child(if busy {
                            Spinner::new().size(px(16.)).into_any_element()
                        } else {
                            h_flex()
                                .child(action_button(
                                    "scheduled-edit",
                                    Icon::Pencil,
                                    "Edit: back into the composer",
                                    RowAction::Edit,
                                ))
                                .child(action_button(
                                    "scheduled-send",
                                    Icon::Send,
                                    "Send now",
                                    RowAction::SendNow,
                                ))
                                .child(action_button(
                                    "scheduled-cancel",
                                    Icon::Cross,
                                    "Cancel",
                                    RowAction::Cancel,
                                ))
                                .into_any_element()
                        })
                }))
                .children(self.error.clone().map(|error| {
                    div()
                        .p(px(4.))
                        .text_size(px(font_size::CAPTION))
                        .text_color(theme.danger)
                        .child(error)
                }))
        });
        v_flex()
            .mx(px(8.))
            .mb(px(4.))
            .rounded(radius::ROW)
            .bg(theme.background.opacity(0.94))
            .border_1()
            .border_color(theme.surface_variant_line)
            .child(header)
            .children(rows)
            .into_any_element()
    }
}
