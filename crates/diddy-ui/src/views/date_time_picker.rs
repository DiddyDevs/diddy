use std::rc::Rc;

use chrono::{Datelike, NaiveDateTime, Timelike};
use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, ScrollHandle, SharedString, div, px};

use crate::components::{h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::send_later_model::{PickerRange, days_in_month, hour_12};
use crate::theme::{ActiveTheme as _, font_size};

/// Takes the local date and time a click picked.
pub type OnPick = Rc<dyn Fn(NaiveDateTime, &mut App)>;

/// The scroll positions of the day, month, year, hour and minute columns.
pub type PickerScrolls = [ScrollHandle; 5];

const CHIP_HEIGHT: f32 = 28.;

/// The chip that shows the chosen date or time and opens its picker: the
/// value with a chevron, tinted while its picker is open.
pub fn value_chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    open: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme().clone();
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
        .child(label.into())
        .child(icon(Icon::ChevronBottom, px(12.)))
}

/// A chip of a picker column: the selected one is tinted, the ones outside
/// the range are greyed out and ignore clicks.
fn chip(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    disabled: bool,
    cx: &App,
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

/// A clickable chip that picks what `picked` returns.
fn pick_chip(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    disabled: bool,
    on_pick: &OnPick,
    picked: impl Fn() -> NaiveDateTime + 'static,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let on_pick = on_pick.clone();
    chip(id, label, selected, disabled, cx).on_click(move |_, _, cx| on_pick(picked(), cx))
}

fn column_title(title: &'static str, cx: &App) -> gpui::Div {
    div()
        .px(px(8.))
        .text_size(px(font_size::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(title)
}

/// One scrollable column of chips with its title.
fn column(
    title: &'static str,
    scroll: &ScrollHandle,
    chips: Vec<gpui::Stateful<gpui::Div>>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme().clone();
    v_flex()
        .gap(px(4.))
        .child(column_title(title, cx))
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

/// The day, month and year columns, scrolled to the chosen date.
pub fn date_columns(
    range: PickerRange,
    scrolls: &PickerScrolls,
    on_pick: OnPick,
    cx: &App,
) -> AnyElement {
    let value = range.value;
    let days = (1..=days_in_month(value.year(), value.month()))
        .map(|day| {
            pick_chip(
                ("day", day as usize),
                day.to_string(),
                day == value.day(),
                range.day_disabled(day),
                &on_pick,
                move || range.with_day(day),
                cx,
            )
        })
        .collect();
    let months = (1..=12u32)
        .map(|month| {
            pick_chip(
                ("month", month as usize),
                month_name(month).to_owned(),
                month == value.month(),
                range.month_disabled(month),
                &on_pick,
                move || range.with_month_and_year(month, range.value.year()),
                cx,
            )
        })
        .collect();
    let years = range
        .year_range()
        .map(|year| {
            pick_chip(
                ("year", usize::try_from(year).unwrap_or(0)),
                year.to_string(),
                year == value.year(),
                false,
                &on_pick,
                move || range.with_month_and_year(range.value.month(), year),
                cx,
            )
        })
        .collect();
    let [day_scroll, month_scroll, year_scroll, ..] = scrolls;
    day_scroll.scroll_to_item(value.day() as usize - 1);
    month_scroll.scroll_to_item(value.month() as usize - 1);
    year_scroll
        .scroll_to_item(usize::try_from(value.year() - *range.year_range().start()).unwrap_or(0));
    h_flex()
        .gap(px(8.))
        .child(column(diddy_i18n::t!("Day"), day_scroll, days, cx))
        .child(column(diddy_i18n::t!("Month"), month_scroll, months, cx))
        .child(column(diddy_i18n::t!("Year"), year_scroll, years, cx))
        .into_any_element()
}

/// The hour and minute columns, and AM and PM on a 12 hour clock, scrolled
/// to the chosen time.
pub fn time_columns(
    range: PickerRange,
    hour24_clock: bool,
    scrolls: &PickerScrolls,
    on_pick: OnPick,
    cx: &App,
) -> AnyElement {
    let value = range.value;
    let hours = if hour24_clock {
        (0..24u32).collect::<Vec<_>>()
    } else {
        [12u32].into_iter().chain(1..12).collect()
    };
    let shown_hour = if hour24_clock {
        value.hour()
    } else {
        hour_12(value.hour())
    };
    let pm = value.hour() >= 12;
    let hour_chips = hours
        .iter()
        .map(|&hour| {
            let hour24 = if hour24_clock {
                hour
            } else {
                hour % 12 + if pm { 12 } else { 0 }
            };
            pick_chip(
                ("hour", hour as usize),
                format!("{hour:02}"),
                hour == shown_hour,
                range.hour_disabled(hour24),
                &on_pick,
                move || {
                    if hour24_clock {
                        range.with_hour(hour)
                    } else {
                        range.with_hour_12(hour)
                    }
                },
                cx,
            )
        })
        .collect();
    let minute_chips = (0..60u32)
        .map(|minute| {
            pick_chip(
                ("minute", minute as usize),
                format!("{minute:02}"),
                minute == value.minute(),
                range.minute_disabled(minute),
                &on_pick,
                move || range.with_minute(minute),
                cx,
            )
        })
        .collect();
    let [.., hour_scroll, minute_scroll] = scrolls;
    hour_scroll.scroll_to_item(
        hours
            .iter()
            .position(|&hour| hour == shown_hour)
            .unwrap_or(0),
    );
    minute_scroll.scroll_to_item(value.minute() as usize);
    let mut row = h_flex()
        .gap(px(8.))
        .child(column(diddy_i18n::t!("Hour"), hour_scroll, hour_chips, cx))
        .child(column(
            diddy_i18n::t!("Minutes"),
            minute_scroll,
            minute_chips,
            cx,
        ));
    if !hour24_clock {
        let period = |is_pm: bool, label: &'static str| {
            pick_chip(
                ("period", usize::from(is_pm)),
                label.to_owned(),
                pm == is_pm,
                range.period_disabled(is_pm),
                &on_pick,
                move || range.with_period(is_pm),
                cx,
            )
        };
        let chips = vec![
            period(false, diddy_i18n::t!("AM")),
            period(true, diddy_i18n::t!("PM")),
        ];
        let theme = cx.theme().clone();
        row = row.child(
            v_flex()
                .gap(px(4.))
                .child(column_title(diddy_i18n::t!("Period"), cx))
                .child(
                    div()
                        .rounded(px(8.))
                        .bg(theme.surface_variant.opacity(0.5))
                        .child(v_flex().p(px(8.)).gap(px(4.)).children(chips)),
                ),
        );
    }
    row.into_any_element()
}

fn month_name(month: u32) -> &'static str {
    const MONTHS: [&str; 12] = [
        diddy_i18n::t_mark!("Jan"),
        diddy_i18n::t_mark!("Feb"),
        diddy_i18n::t_mark!("Mar"),
        diddy_i18n::t_mark!("Apr"),
        diddy_i18n::t_mark!("May"),
        diddy_i18n::t_mark!("Jun"),
        diddy_i18n::t_mark!("Jul"),
        diddy_i18n::t_mark!("Aug"),
        diddy_i18n::t_mark!("Sep"),
        diddy_i18n::t_mark!("Oct"),
        diddy_i18n::t_mark!("Nov"),
        diddy_i18n::t_mark!("Dec"),
    ];
    MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .map(diddy_i18n::text)
        .unwrap_or("")
}
