//! Dates and times as Diddy words them. The browser's time zone comes in as a
//! [`Civil`] date and time, so the rules need no clock.

use diddy_i18n::{t, tc};

/// A local date and time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i32,
    /// From 1.
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl Civil {
    /// Days since 1 January 1970, to tell how far apart two dates are
    /// (Howard Hinnant's `days_from_civil`).
    pub fn day_number(&self) -> i64 {
        let month = i64::from(self.month);
        let year = i64::from(self.year) - i64::from(month <= 2);
        let era = year.div_euclid(400);
        let year_of_era = year.rem_euclid(400);
        let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + i64::from(self.day) - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    fn weekday(&self) -> u32 {
        // 1 January 1970 was a Thursday.
        u32::try_from((self.day_number() + 4).rem_euclid(7)).unwrap_or(0)
    }
}

/// `9:05 AM`, as Diddy's clock is set out of the box.
pub fn clock(time: Civil) -> String {
    let half = if time.hour < 12 { "AM" } else { "PM" };
    let hour = match time.hour % 12 {
        0 => 12,
        hour => hour,
    };
    format!("{hour}:{:02} {half}", time.minute)
}

fn month(month: u32) -> &'static str {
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

fn short_month(month: u32) -> &'static str {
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

fn short_weekday(weekday: u32) -> &'static str {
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

fn date(time: Civil, month: &str) -> String {
    t!(
        "{{day}} {{month}} {{year}}",
        day = time.day,
        month = month,
        year = time.year
    )
}

/// The words of a day separator: "Today", "Yesterday", "5 December 2026".
pub fn day_label(day: Civil, today: Civil) -> String {
    match today.day_number() - day.day_number() {
        0 => t!("Today").to_owned(),
        1 => t!("Yesterday").to_owned(),
        _ => date(day, month(day.month)),
    }
}

/// The time next to a sender's name: just the clock for today, "Yesterday
/// 9:43 AM" for yesterday and "5 Dec 2026 9:43 AM" for older messages.
pub fn header_label(time: Civil, today: Civil) -> String {
    let clock = clock(time);
    match today.day_number() - time.day_number() {
        ..=0 => clock,
        1 => t!("Yesterday {{clock}}", clock = clock).to_owned(),
        _ => format!("{} {clock}", date(time, short_month(time.month))),
    }
}

/// The time on a room's row, in as few letters as say it: the clock today,
/// then "Yesterday", the weekday for a week, the day and month for this year
/// and the whole date before that.
pub fn row_label(time: Civil, today: Civil) -> String {
    match today.day_number() - time.day_number() {
        // The sender's clock may be ahead.
        ..=0 => clock(time),
        1 => t!("Yesterday").to_owned(),
        2..=6 => short_weekday(time.weekday()).to_owned(),
        _ if time.year == today.year => t!(
            "{{day}} {{month}}",
            day = time.day,
            month = short_month(time.month)
        ),
        _ => date(time, short_month(time.month)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Civil {
        Civil {
            year,
            month,
            day,
            hour,
            minute,
        }
    }

    #[test]
    fn days_are_counted_across_months_and_leap_years() {
        assert_eq!(at(1970, 1, 1, 0, 0).day_number(), 0);
        assert_eq!(at(2000, 3, 1, 0, 0).day_number(), 11_017);
        assert_eq!(
            at(2028, 3, 1, 0, 0).day_number() - at(2028, 2, 28, 0, 0).day_number(),
            2
        );
    }

    #[test]
    fn the_clock_has_twelve_hours() {
        assert_eq!(clock(at(2026, 1, 1, 0, 5)), "12:05 AM");
        assert_eq!(clock(at(2026, 1, 1, 12, 0)), "12:00 PM");
        assert_eq!(clock(at(2026, 1, 1, 21, 43)), "9:43 PM");
    }

    #[test]
    fn older_days_say_more() {
        let today = at(2026, 12, 23, 12, 0);
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(day_label(at(2026, 12, 22, 23, 59), today), "Yesterday");
        assert_eq!(day_label(at(2026, 12, 5, 0, 0), today), "5 December 2026");
        let older = at(2026, 12, 5, 9, 43);
        assert_eq!(header_label(older, today), "5 Dec 2026 9:43 AM");
        assert_eq!(
            header_label(at(2026, 12, 22, 9, 43), today),
            "Yesterday 9:43 AM"
        );
        // A sender whose clock is ahead.
        assert_eq!(header_label(at(2026, 12, 24, 1, 0), today), "1:00 AM");
        assert_eq!(row_label(at(2026, 12, 21, 9, 0), today), "Mon");
        assert_eq!(row_label(older, today), "5 Dec");
        assert_eq!(row_label(at(2025, 12, 5, 9, 0), today), "5 Dec 2025");
    }
}
