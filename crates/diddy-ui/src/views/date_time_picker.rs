use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, ScrollHandle, SharedString, div, px};
use jiff::civil::DateTime;

use crate::components::{focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::send_later_model::{PickerRange, clock_of, day_of, days_in_month, hour_12};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Takes the local date and time a click picked.
pub type OnPick = Rc<dyn Fn(DateTime, &mut App)>;

/// The scroll positions of the day, month, year, hour and minute columns.
/// Fresh ones show the choice once their column opens.
pub type PickerScrolls = [ColumnScroll; 5];

/// Where a column is scrolled to.
#[derive(Default)]
pub struct ColumnScroll {
    handle: ScrollHandle,
    /// The choice it last scrolled to.
    shown: Cell<Option<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollTo {
    /// This chip becomes the first one in view.
    Top(usize),
    /// Only as far as it takes to see this chip.
    See(usize),
}

/// How a column follows its choice. It moves only when the choice does: drawn
/// again after a turn of the wheel, it has to stay where the user left it.
fn scroll_to(shown: Option<usize>, chosen: usize) -> Option<ScrollTo> {
    /// Chips above the choice in a column that just opened.
    const ABOVE: usize = 2;
    match shown {
        None => (chosen > ABOVE).then(|| ScrollTo::Top(chosen - ABOVE)),
        Some(shown) => (shown != chosen).then_some(ScrollTo::See(chosen)),
    }
}

impl ColumnScroll {
    fn follow(&self, chosen: usize) {
        match scroll_to(self.shown.replace(Some(chosen)), chosen) {
            Some(ScrollTo::Top(ix)) => self.handle.scroll_to_top_of_item(ix),
            Some(ScrollTo::See(ix)) => self.handle.scroll_to_item(ix),
            None => {}
        }
    }
}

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
    let hover = theme.list_hover;
    let chip = h_flex()
        .id(id)
        .h(fs(32.))
        .when(crate::state::on_phone(cx), |el| {
            el.h_auto()
                .min_h(px(crate::phone_model::TOUCH_TARGET))
                .max_w_full()
        })
        .px(px(12.))
        .gap(px(6.))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(theme.surface_variant_line)
        .text_size(fs(font_size::BODY))
        .when(crate::state::on_phone(cx), |el| {
            el.border_0()
                .rounded(px(12.))
                .bg(theme.secondary)
                .text_color(theme.link)
        })
        .when(open, |el| el.bg(hover))
        .hover(move |el| el.bg(hover))
        .child(label.into())
        .child(icon(Icon::ChevronBottom, px(12.)));
    focus::control(chip, &theme).cursor_pointer()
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
        .h(fs(CHIP_HEIGHT))
        .when(crate::state::on_phone(cx), |el| {
            el.h_auto().min_h(px(crate::phone_model::TOUCH_TARGET))
        })
        .flex_none()
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(radius::SMALL)
        .when(crate::state::on_phone(cx), |el| {
            el.px(px(4.)).justify_center().rounded(px(12.))
        })
        .text_size(fs(font_size::BODY))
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
    picked: impl Fn() -> DateTime + 'static,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let on_pick = on_pick.clone();
    chip(id, label, selected, disabled, cx).on_click(move |_, _, cx| on_pick(picked(), cx))
}

fn column_title(title: &'static str, cx: &App) -> gpui::Div {
    div()
        .px(px(8.))
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(title)
}

/// One scrollable column of chips with its title; the chip at `chosen` is in
/// view.
fn column(
    title: &'static str,
    scroll: &ColumnScroll,
    chosen: usize,
    chips: Vec<gpui::Stateful<gpui::Div>>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme().clone();
    scroll.follow(chosen);
    v_flex()
        .gap(px(4.))
        .child(column_title(title, cx))
        .child(
            // The chips are its direct children: the handle counts those.
            v_flex()
                .id(title)
                .h(px(200.))
                .p(px(8.))
                .gap(px(4.))
                .rounded(px(8.))
                .bg(theme.surface_variant.opacity(0.5))
                .track_scroll(&scroll.handle)
                .overflow_y_scroll()
                .children(chips),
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
    let (chosen_year, chosen_month, chosen_day) = day_of(range.value);
    let days = (1..=days_in_month(chosen_year, chosen_month))
        .map(|day| {
            pick_chip(
                ("day", day as usize),
                day.to_string(),
                day == chosen_day,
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
                diddy_core::dates::short_month_name(month).to_owned(),
                month == chosen_month,
                range.month_disabled(month),
                &on_pick,
                move || range.with_month_and_year(month, chosen_year),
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
                year == chosen_year,
                false,
                &on_pick,
                move || range.with_month_and_year(chosen_month, year),
                cx,
            )
        })
        .collect();
    let [day_scroll, month_scroll, year_scroll, ..] = scrolls;
    let day = chosen_day as usize - 1;
    let month = chosen_month as usize - 1;
    let year = usize::try_from(chosen_year - *range.year_range().start()).unwrap_or(0);
    h_flex()
        .gap(px(8.))
        .child(column(diddy_i18n::t!("Day"), day_scroll, day, days, cx))
        .child(column(
            diddy_i18n::t!("Month"),
            month_scroll,
            month,
            months,
            cx,
        ))
        .child(column(diddy_i18n::t!("Year"), year_scroll, year, years, cx))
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
    let (chosen_hour, chosen_minute) = clock_of(range.value);
    let hours = if hour24_clock {
        (0..24u32).collect::<Vec<_>>()
    } else {
        [12u32].into_iter().chain(1..12).collect()
    };
    let shown_hour = if hour24_clock {
        chosen_hour
    } else {
        hour_12(chosen_hour)
    };
    let pm = chosen_hour >= 12;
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
                minute == chosen_minute,
                range.minute_disabled(minute),
                &on_pick,
                move || range.with_minute(minute),
                cx,
            )
        })
        .collect();
    let [.., hour_scroll, minute_scroll] = scrolls;
    let hour = hours.iter().position(|&hour| hour == shown_hour);
    let mut row = h_flex()
        .gap(px(8.))
        .child(column(
            diddy_i18n::t!("Hour"),
            hour_scroll,
            hour.unwrap_or(0),
            hour_chips,
            cx,
        ))
        .child(column(
            diddy_i18n::t!("Minutes"),
            minute_scroll,
            chosen_minute as usize,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_opens_at_the_choice_with_some_chips_above() {
        assert_eq!(scroll_to(None, 57), Some(ScrollTo::Top(55)));
        assert_eq!(scroll_to(None, 1), None, "in view already");
    }

    #[test]
    fn a_column_moves_only_with_the_choice() {
        assert_eq!(scroll_to(Some(8), 8), None);
        // February has no 31st.
        assert_eq!(scroll_to(Some(30), 27), Some(ScrollTo::See(27)));
    }
}
