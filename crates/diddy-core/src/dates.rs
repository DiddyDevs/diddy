//! Month and weekday names and worded dates, in the interface language (#824).
//! Only for what is shown: dates in files, logs and messages stay as they are.
//!
//! Months count from 1 (January), weekdays from 0 (Sunday).

use diddy_i18n::{t, tc};

/// The month's name; a month out of range is the nearest one.
pub fn month_name(month: u32) -> &'static str {
    match month {
        ..=1 => tc!("month", "January"),
        2 => tc!("month", "February"),
        3 => tc!("month", "March"),
        4 => tc!("month", "April"),
        5 => tc!("month", "May"),
        6 => tc!("month", "June"),
        7 => tc!("month", "July"),
        8 => tc!("month", "August"),
        9 => tc!("month", "September"),
        10 => tc!("month", "October"),
        11 => tc!("month", "November"),
        _ => tc!("month", "December"),
    }
}

/// The month's short name, a text of its own: the first letters of the full
/// one are not the short form in every language.
pub fn short_month_name(month: u32) -> &'static str {
    match month {
        ..=1 => tc!("short month", "Jan"),
        2 => tc!("short month", "Feb"),
        3 => tc!("short month", "Mar"),
        4 => tc!("short month", "Apr"),
        5 => tc!("short month", "May"),
        6 => tc!("short month", "Jun"),
        7 => tc!("short month", "Jul"),
        8 => tc!("short month", "Aug"),
        9 => tc!("short month", "Sep"),
        10 => tc!("short month", "Oct"),
        11 => tc!("short month", "Nov"),
        _ => tc!("short month", "Dec"),
    }
}

pub fn weekday_name(weekday: u32) -> &'static str {
    match weekday % 7 {
        0 => tc!("weekday", "Sunday"),
        1 => tc!("weekday", "Monday"),
        2 => tc!("weekday", "Tuesday"),
        3 => tc!("weekday", "Wednesday"),
        4 => tc!("weekday", "Thursday"),
        5 => tc!("weekday", "Friday"),
        _ => tc!("weekday", "Saturday"),
    }
}

pub fn short_weekday_name(weekday: u32) -> &'static str {
    match weekday % 7 {
        0 => tc!("short weekday", "Sun"),
        1 => tc!("short weekday", "Mon"),
        2 => tc!("short weekday", "Tue"),
        3 => tc!("short weekday", "Wed"),
        4 => tc!("short weekday", "Thu"),
        5 => tc!("short weekday", "Fri"),
        _ => tc!("short weekday", "Sat"),
    }
}

/// The `dd` of a date format.
pub fn two_letter_weekday_name(weekday: u32) -> &'static str {
    match weekday % 7 {
        0 => tc!("two-letter weekday", "Su"),
        1 => tc!("two-letter weekday", "Mo"),
        2 => tc!("two-letter weekday", "Tu"),
        3 => tc!("two-letter weekday", "We"),
        4 => tc!("two-letter weekday", "Th"),
        5 => tc!("two-letter weekday", "Fr"),
        _ => tc!("two-letter weekday", "Sa"),
    }
}

/// "22 December 2026".
pub fn long_date(year: i32, month: u32, day: u32) -> String {
    day_first_date(year, month_name(month), day)
}

/// "22 Dec 2026".
pub fn short_date(year: i32, month: u32, day: u32) -> String {
    day_first_date(year, short_month_name(month), day)
}

fn day_first_date(year: i32, month: &str, day: u32) -> String {
    t!(
        "{{day}} {{month}} {{year}}",
        day = day,
        month = month,
        year = year
    )
}

/// "Dec 22, 2026".
pub fn month_first_date(year: i32, month: u32, day: u32) -> String {
    t!(
        "{{month}} {{day}}, {{year}}",
        month = short_month_name(month),
        day = day,
        year = year
    )
}

/// "Tue 22 Dec", with the year when one is given.
pub fn weekday_date(weekday: u32, day: u32, month: u32, year: Option<i32>) -> String {
    let weekday = short_weekday_name(weekday);
    let month = short_month_name(month);
    match year {
        Some(year) => t!(
            "{{weekday}} {{day}} {{month}} {{year}}",
            weekday = weekday,
            day = day,
            month = month,
            year = year
        ),
        None => t!(
            "{{weekday}} {{day}} {{month}}",
            weekday = weekday,
            day = day,
            month = month
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_worded_in_english() {
        assert_eq!(long_date(2026, 12, 22), "22 December 2026");
        assert_eq!(short_date(2026, 12, 22), "22 Dec 2026");
        assert_eq!(month_first_date(2026, 12, 2), "Dec 2, 2026");
        assert_eq!(weekday_date(2, 22, 12, None), "Tue 22 Dec");
        assert_eq!(weekday_date(5, 1, 1, Some(2027)), "Fri 1 Jan 2027");
    }

    #[test]
    fn a_month_out_of_range_is_the_nearest_one() {
        assert_eq!(month_name(0), "January");
        assert_eq!(short_month_name(13), "Dec");
        assert_eq!(weekday_name(7), "Sunday");
    }
}
