use std::rc::Rc;
use web_time::{Duration, SystemTime, UNIX_EPOCH};

use diddy_core::scheduled::{
    MAX_AHEAD_MS, MIN_LEAD_MS, SendAtCheck, check_send_at, count_label, failure_reason,
    route_explanation,
};
use diddy_core::{Delivery, Route, RoutePreview, ScheduledDraft, ScheduledRow};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FontWeight, SharedString,
    Window, div, px,
};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use super::date_time_picker::{OnPick, PickerScrolls, date_columns, time_columns, value_chip};
use crate::components::{
    Button, IconButton, IconButtonSize, Modal, Spinner, focus, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::send_later_model::{
    PickerRange, QuickPick, RowAction, default_custom_time, failed_detail, format_send_at,
    picked_ms, queue_detail, quick_picks, row_actions, send_at_parts,
};
use crate::settings;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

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
    cancelled: bool,
    error: Option<SharedString>,
    preview: Option<RoutePreview>,
    preview_generation: u64,
    open_picker: Option<PickerKind>,
    scrolls: PickerScrolls,
}

impl EventEmitter<SendLaterEvent> for SendLaterDialog {}

impl SendLaterDialog {
    pub fn new(state: Entity<AppState>, room_id: String, cx: &mut Context<Self>) -> Self {
        let now = now_ms();
        let mut this = Self {
            state,
            room_id,
            opened_at: now,
            picks: quick_picks(now, &TimeZone::system()),
            custom_ms: default_custom_time(now, &TimeZone::system()),
            prefer_local: false,
            busy: false,
            cancelled: false,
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

    /// Whether the user closed the dialog. A message that is just being
    /// scheduled is taken back then.
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.cancelled = true;
        cx.emit(SendLaterEvent::Cancel);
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
        self.scrolls = PickerScrolls::default();
        cx.notify();
    }

    fn range(&self) -> Option<PickerRange> {
        PickerRange::new(
            self.opened_at + MIN_LEAD_MS,
            self.opened_at + MAX_AHEAD_MS,
            self.custom_ms,
            &TimeZone::system(),
        )
    }

    /// Applies a change of the picker: the new local date and time.
    fn pick(&mut self, picked: DateTime, cx: &mut Context<Self>) {
        if let Some(at) = picked_ms(picked, &TimeZone::system()) {
            self.set_custom(at, cx);
        }
    }
}

impl SendLaterDialog {
    /// The picked date and time go to [`Self::pick`].
    fn on_pick(cx: &mut Context<Self>) -> OnPick {
        let this = cx.entity();
        Rc::new(move |picked: DateTime, cx: &mut App| {
            this.update(cx, |this, cx| this.pick(picked, cx))
        })
    }

    fn date_picker(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let range = self.range()?;
        Some(date_columns(range, &self.scrolls, Self::on_pick(cx), cx))
    }

    fn time_picker(&mut self, hour24_clock: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let range = self.range()?;
        Some(time_columns(
            range,
            hour24_clock,
            &self.scrolls,
            Self::on_pick(cx),
            cx,
        ))
    }
}

impl Render for SendLaterDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hour24 = settings::hour24(cx);
        let opened = self.opened_at;
        let check = check_send_at(self.custom_ms, now_ms());
        let (day_label, time_label) =
            send_at_parts(self.custom_ms, opened, hour24, &TimeZone::system());
        let this = cx.entity();

        let busy = self.busy;
        let open_picker = self.open_picker;
        let picks: Vec<_> = self
            .picks
            .clone()
            .into_iter()
            .map(|pick| {
                let this = this.clone();
                let row = h_flex()
                    .id(("quick-pick", pick.id as usize))
                    .h(fs(40.))
                    .when(crate::state::on_phone(cx), |el| {
                        el.h_auto()
                            .min_h(px(crate::phone_model::TOUCH_TARGET))
                            .max_w_full()
                    })
                    .px(px(12.))
                    .gap(px(8.))
                    .justify_between()
                    .rounded(radius::CONTROL)
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(theme.secondary_line)
                    .when(crate::state::on_phone(cx), |el| {
                        el.flex_wrap().border_0().py(px(8.)).rounded(px(14.))
                    })
                    .text_size(fs(font_size::BODY))
                    .when(!busy, |el| el.hover(|el| el.bg(theme.secondary_hover)))
                    .when(busy, |el| el.opacity(0.5))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(icon(Icon::RecentClock, px(16.)))
                            .child(div().font_weight(FontWeight::MEDIUM).child(pick.id.label())),
                    )
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(format_send_at(
                                pick.at_ms,
                                opened,
                                hour24,
                                &TimeZone::system(),
                            )),
                    );
                if busy {
                    return row;
                }
                focus::control(row, &theme)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.schedule(pick.at_ms, cx));
                    })
            })
            .collect();

        let picker_chip = |id: &'static str, label: String, kind: PickerKind, cx: &App| {
            let this = this.clone();
            value_chip(id, label, open_picker == Some(kind), cx).on_click(move |_, _, cx| {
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
                            diddy_i18n::t!("Let the server send it instead")
                        } else {
                            diddy_i18n::t!("Send from this device instead")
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
                                        .text_size(fs(font_size::CAPTION))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(text.title),
                                )
                                .into_any_element(),
                            div()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(text.text)
                                .into_any_element(),
                            div()
                                .when(offer_switch, |el| {
                                    el.child(
                                        Button::new("send-later-route", switch_label)
                                            .secondary()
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
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!(
                            "Text messages only: attachments cannot be scheduled."
                        )),
                )
        };

        Modal::new("send-later", diddy_i18n::t!("Send Later"))
            .width(px(420.))
            .on_close({
                let this = this.clone();
                move |_, _, cx| this.update(cx, |this, cx| this.cancel(cx))
            })
            .child(v_flex().gap(px(8.)).children(picks))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::t!("Pick date and time")),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(picker_chip(
                                "send-later-date",
                                day_label,
                                PickerKind::Date,
                                cx,
                            ))
                            .child(picker_chip(
                                "send-later-time",
                                time_label,
                                PickerKind::Time,
                                cx,
                            ))
                            .child(div().flex_1())
                            .child({
                                let this = this.clone();
                                let at = self.custom_ms;
                                Button::new("send-later-schedule", diddy_i18n::t!("Schedule"))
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
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.danger)
                            .child(message)
                    })),
            )
            .child(route_box)
            .error(self.error.clone())
            .footer({
                let this = this.clone();
                Button::new("send-later-cancel", diddy_i18n::t!("Cancel"))
                    .ghost()
                    .on_click(move |_, _, cx| this.update(cx, |this, cx| this.cancel(cx)))
            })
    }
}

// ---------------------------------------------------------------------------
// The bar above the composer
// ---------------------------------------------------------------------------

pub enum ScheduledBarEvent {
    /// A scheduled message was taken back: its text goes into the composer of
    /// its room, which may not be the open one any more.
    Edit {
        room_id: String,
        draft: ScheduledDraft,
    },
}

impl EventEmitter<ScheduledBarEvent> for ScheduledBar {}

/// "1 scheduled message" above the composer, with edit, send now and cancel
/// for each message. Messages that were not sent are listed in every room.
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
        if action == RowAction::Copy {
            if let Some(row) = self.rows.iter().find(|row| row.key == key) {
                cx.write_to_clipboard(ClipboardItem::new_string(row.text.clone()));
            }
            return;
        }
        if self.busy.is_some() {
            return;
        }
        let row = self.rows.iter().find(|row| row.key == key);
        let Some(room_id) = row.map(|row| row.room_id.clone()) else {
            return;
        };
        self.busy = Some(key.clone());
        self.error = None;
        let core = self.state.read(cx).core().clone();
        let edit = matches!(action, RowAction::Edit);
        let (cancel_or_send, take) = match action {
            RowAction::Edit => (None, Some(core.take_scheduled_for_edit(key.clone()))),
            RowAction::SendNow | RowAction::Retry => {
                (Some(core.send_scheduled_now(key.clone())), None)
            }
            RowAction::Cancel | RowAction::Discard => {
                (Some(core.cancel_scheduled(key.clone())), None)
            }
            // Handled above.
            RowAction::Copy => (None, None),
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
                    cx.emit(ScheduledBarEvent::Edit { room_id, draft });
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
        let hour24 = settings::hour24(cx);
        let now = now_ms();
        let this = cx.entity();
        // Failed messages come first, so the first one that is not is the next
        // to go out here.
        let failed = self
            .rows
            .iter()
            .filter(|row| matches!(row.delivery, Delivery::Failed { .. }))
            .count();
        let next = self
            .rows
            .get(failed)
            .map_or(next.send_at_ms, |row| row.send_at_ms);
        let header = {
            let this = this.clone();
            let line = h_flex()
                .id("scheduled-bar-toggle")
                .px(px(12.))
                .py(px(4.))
                .gap(px(8.))
                .rounded(radius::CONTROL)
                .child(icon(
                    if failed > 0 {
                        Icon::Warning
                    } else {
                        Icon::RecentClock
                    },
                    px(16.),
                ))
                .child(
                    div()
                        .flex_none()
                        .text_size(fs(font_size::BODY))
                        .font_weight(FontWeight::BOLD)
                        .when(failed > 0, |el| el.text_color(theme.danger))
                        .child(if failed > 0 {
                            diddy_i18n::tn!(
                                "{{count}} scheduled message was not sent",
                                "{{count}} scheduled messages were not sent",
                                failed
                            )
                            .to_string()
                        } else {
                            count_label(self.rows.len())
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .when(!self.open && failed == 0, |el| {
                            el.child(diddy_i18n::t!(
                                "Next: {{time}}",
                                time = format_send_at(next, now, hour24, &TimeZone::system())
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
                ));
            focus::control(line, &theme)
                .cursor_pointer()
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
                .children(self.rows.iter().enumerate().map(|(index, row)| {
                    let busy = self.busy.as_deref() == Some(row.key.as_str())
                        || row.delivery == Delivery::Sending;
                    let this_room = self.room_id.as_deref() == Some(row.room_id.as_str());
                    let (detail, failed) = match &row.delivery {
                        Delivery::Failed { reason } => (
                            failed_detail(failure_reason(reason), row.room_name.as_deref()),
                            true,
                        ),
                        Delivery::Waiting | Delivery::Sending => (
                            queue_detail(
                                &format_send_at(row.send_at_ms, now, hour24, &TimeZone::system()),
                                row.route.label(),
                                row.encrypted_ahead,
                                row.own,
                            ),
                            false,
                        ),
                    };
                    let action_button = |action: RowAction| {
                        let (id, glyph, tip) = match action {
                            RowAction::Edit => (
                                "scheduled-edit",
                                Icon::Pencil,
                                diddy_i18n::t!("Edit: back into the composer"),
                            ),
                            RowAction::SendNow => {
                                ("scheduled-send", Icon::Send, diddy_i18n::t!("Send now"))
                            }
                            RowAction::Cancel => {
                                ("scheduled-cancel", Icon::Cross, diddy_i18n::t!("Cancel"))
                            }
                            RowAction::Retry => {
                                ("scheduled-retry", Icon::Reload, diddy_i18n::t!("Try again"))
                            }
                            RowAction::Copy => {
                                ("scheduled-copy", Icon::File, diddy_i18n::t!("Copy text"))
                            }
                            RowAction::Discard => {
                                ("scheduled-discard", Icon::Delete, diddy_i18n::t!("Discard"))
                            }
                        };
                        let this = this.clone();
                        let key = row.key.clone();
                        IconButton::new((id, index), glyph, tip)
                            .size(IconButtonSize::Small)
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
                                .child(div().truncate().text_size(fs(font_size::BODY)).child(
                                    if row.preview.is_empty() {
                                        diddy_i18n::t!("Message").to_owned()
                                    } else {
                                        row.preview.clone()
                                    },
                                ))
                                .child(
                                    div()
                                        .text_size(fs(font_size::CAPTION))
                                        // The reason is read in full.
                                        .map(|el| {
                                            if failed {
                                                el.text_color(theme.danger)
                                            } else {
                                                el.truncate().text_color(theme.muted_foreground)
                                            }
                                        })
                                        .child(detail),
                                ),
                        )
                        .child(if busy {
                            Spinner::new().size(px(16.)).into_any_element()
                        } else {
                            h_flex()
                                .children(
                                    row_actions(failed, this_room)
                                        .iter()
                                        .map(|action| action_button(*action)),
                                )
                                .into_any_element()
                        })
                }))
                .children(self.error.clone().map(|error| {
                    div()
                        .p(px(4.))
                        .text_size(fs(font_size::CAPTION))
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
