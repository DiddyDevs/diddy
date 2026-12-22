use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Timelike};

use crate::timeline_model::clock_label_with;

const MINUTE_MS: u64 = 60 * 1000;
const HOUR_MS: u64 = 60 * MINUTE_MS;

/// "This evening" is offered only while it is at least this far away.
pub const EVENING_MIN_LEAD_MS: u64 = 30 * MINUTE_MS;
pub const EVENING_HOUR: u32 = 18;
pub const MORNING_HOUR: u32 = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickPickId {
    Hour,
    Evening,
    Tomorrow,
}

impl QuickPickId {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hour => diddy_i18n::t!("In 1 hour"),
            Self::Evening => diddy_i18n::t!("This evening"),
            Self::Tomorrow => diddy_i18n::t!("Tomorrow morning"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuickPick {
    pub id: QuickPickId,
    pub at_ms: u64,
}

pub(crate) fn local<Tz: TimeZone>(ms: u64, tz: &Tz) -> Option<NaiveDateTime> {
    let ms = i64::try_from(ms).ok()?;
    Some(tz.timestamp_millis_opt(ms).single()?.naive_local())
}

pub(crate) fn to_ms<Tz: TimeZone>(local: NaiveDateTime, tz: &Tz) -> Option<u64> {
    // A time that does not exist (the hour skipped by daylight saving) is
    // taken an hour later; an ambiguous one is the earlier of the two.
    let time = tz.from_local_datetime(&local).earliest().or_else(|| {
        tz.from_local_datetime(&(local + Duration::hours(1)))
            .earliest()
    })?;
    u64::try_from(time.timestamp_millis()).ok()
}

fn start_of_minute(ms: u64) -> u64 {
    ms / MINUTE_MS * MINUTE_MS
}

/// The time at `hour:00` local time, `days_ahead` days after the day of `now`.
fn at_local_hour<Tz: TimeZone>(now: u64, days_ahead: i64, hour: u32, tz: &Tz) -> Option<u64> {
    let day = local(now, tz)?.date() + Duration::days(days_ahead);
    to_ms(day.and_hms_opt(hour, 0, 0)?, tz)
}

/// The quick picks of the menu: in one hour, today at 18:00 (only while that
/// is at least half an hour away) and tomorrow at 9:00.
pub fn quick_picks<Tz: TimeZone>(now: u64, tz: &Tz) -> Vec<QuickPick> {
    let mut picks = vec![QuickPick {
        id: QuickPickId::Hour,
        at_ms: start_of_minute(now + HOUR_MS),
    }];
    if let Some(evening) = at_local_hour(now, 0, EVENING_HOUR, tz)
        && evening.saturating_sub(now) >= EVENING_MIN_LEAD_MS
        && evening > now
    {
        picks.push(QuickPick {
            id: QuickPickId::Evening,
            at_ms: evening,
        });
    }
    if let Some(tomorrow) = at_local_hour(now, 1, MORNING_HOUR, tz) {
        picks.push(QuickPick {
            id: QuickPickId::Tomorrow,
            at_ms: tomorrow,
        });
    }
    picks
}

/// The default of the free date and time choice: the next full hour that is at
/// least an hour away.
pub fn default_custom_time<Tz: TimeZone>(now: u64, tz: &Tz) -> u64 {
    let soonest = now + HOUR_MS;
    let Some(at) = local(soonest, tz) else {
        return soonest;
    };
    let on_the_hour = at.minute() == 0 && at.second() == 0 && at.nanosecond() == 0;
    if on_the_hour {
        return soonest;
    }
    let truncated = at
        .date()
        .and_hms_opt(at.hour(), 0, 0)
        .map(|hour| hour + Duration::hours(1));
    truncated
        .and_then(|next| to_ms(next, tz))
        .unwrap_or(soonest)
}

fn day_index<Tz: TimeZone>(ms: u64, tz: &Tz) -> Option<i64> {
    let date: NaiveDate = local(ms, tz)?.date();
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1)?;
    Some(date.signed_duration_since(epoch).num_days())
}

/// The day and the time of a send time: (`Today`, `6:00 PM`) or
/// (`Mon 17 Nov`, `09:00`), with the year when it is not this one.
pub fn send_at_parts<Tz: TimeZone>(at: u64, now: u64, hour24: bool, tz: &Tz) -> (String, String)
where
    Tz::Offset: std::fmt::Display,
{
    let (Some(when), Some(today), Some(day), Some(now_day)) = (
        tz.timestamp_millis_opt(i64::try_from(at).unwrap_or(0))
            .single(),
        local(now, tz),
        day_index(at, tz),
        day_index(now, tz),
    ) else {
        return (String::new(), String::new());
    };
    let clock = clock_label_with(&when, hour24);
    let label = match day - now_day {
        0 => diddy_i18n::t!("Today").to_owned(),
        1 => diddy_i18n::t!("Tomorrow").to_owned(),
        -1 => diddy_i18n::t!("Yesterday").to_owned(),
        _ => diddy_core::dates::weekday_date(
            when.weekday().num_days_from_sunday(),
            when.day(),
            when.month(),
            (when.year() != today.year()).then(|| when.year()),
        ),
    };
    (label, clock)
}

/// "Today, 18:00", "Tomorrow, 09:00", "Mon 17 Nov, 09:00".
pub fn format_send_at<Tz: TimeZone>(at: u64, now: u64, hour24: bool, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let (day, clock) = send_at_parts(at, now, hour24, tz);
    format!("{day}, {clock}")
}

/// A time in the picker's own clock: 12 hours with a period, or 24 hours.
fn hour24_from_12(hour: u32, pm: bool) -> u32 {
    hour % 12 + if pm { 12 } else { 0 }
}

/// The hour on a 12 hour clock, 1 to 12.
pub fn hour_12(hour24: u32) -> u32 {
    match hour24 % 12 {
        0 => 12,
        hour => hour,
    }
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(year, month, 1)
        .zip(NaiveDate::from_ymd_opt(next_year, next_month, 1))
        .map_or(30, |(first, next)| {
            u32::try_from(next.signed_duration_since(first).num_days()).unwrap_or(30)
        })
}

/// The range the picker lets the user choose from, and the choice, as local
/// date and time.
#[derive(Clone, Copy, Debug)]
pub struct PickerRange {
    pub min: NaiveDateTime,
    pub max: NaiveDateTime,
    pub value: NaiveDateTime,
}

impl PickerRange {
    pub fn new<Tz: TimeZone>(min: u64, max: u64, value: u64, tz: &Tz) -> Option<Self> {
        Some(Self {
            min: local(min, tz)?,
            max: local(max, tz)?,
            value: local(value, tz)?,
        })
    }

    fn clamped(&self, candidate: NaiveDateTime) -> NaiveDateTime {
        candidate.clamp(self.min, self.max)
    }

    pub fn year_range(&self) -> std::ops::RangeInclusive<i32> {
        self.min.year()..=self.max.year()
    }

    pub fn day_disabled(&self, day: u32) -> bool {
        let (y, m) = (self.value.year(), self.value.month());
        let before = (y, m) == (self.min.year(), self.min.month()) && day < self.min.day();
        let after = (y, m) == (self.max.year(), self.max.month()) && day > self.max.day();
        before || after
    }

    pub fn month_disabled(&self, month: u32) -> bool {
        let y = self.value.year();
        let before = y == self.min.year() && month < self.min.month();
        let after = y == self.max.year() && month > self.max.month();
        before || after
    }

    /// An hour on the 24 hour clock.
    pub fn hour_disabled(&self, hour: u32) -> bool {
        let day = self.value.date();
        (day == self.min.date() && hour < self.min.hour())
            || (day == self.max.date() && hour > self.max.hour())
    }

    pub fn minute_disabled(&self, minute: u32) -> bool {
        let (day, hour) = (self.value.date(), self.value.hour());
        (day == self.min.date() && hour == self.min.hour() && minute < self.min.minute())
            || (day == self.max.date() && hour == self.max.hour() && minute > self.max.minute())
    }

    pub fn period_disabled(&self, pm: bool) -> bool {
        let day = self.value.date();
        (day == self.min.date() && !pm && self.min.hour() >= 12)
            || (day == self.max.date() && pm && self.max.hour() < 12)
    }

    pub fn with_day(&self, day: u32) -> NaiveDateTime {
        let date = self.value.date().with_day(day).unwrap_or(self.value.date());
        self.clamped(date.and_time(self.value.time()))
    }

    pub fn with_month_and_year(&self, month: u32, year: i32) -> NaiveDateTime {
        let day = self.value.day().min(days_in_month(year, month));
        let date = NaiveDate::from_ymd_opt(year, month, day).unwrap_or(self.value.date());
        self.clamped(date.and_time(self.value.time()))
    }

    pub fn with_hour(&self, hour24: u32) -> NaiveDateTime {
        let time = self.value.time().with_hour(hour24.min(23));
        self.clamped(time.map_or(self.value, |time| self.value.date().and_time(time)))
    }

    /// An hour of the 12 hour clock keeps the period of the choice.
    pub fn with_hour_12(&self, hour: u32) -> NaiveDateTime {
        self.with_hour(hour24_from_12(hour, self.value.hour() >= 12))
    }

    pub fn with_minute(&self, minute: u32) -> NaiveDateTime {
        let time = self.value.time().with_minute(minute.min(59));
        self.clamped(time.map_or(self.value, |time| self.value.date().and_time(time)))
    }

    pub fn with_period(&self, pm: bool) -> NaiveDateTime {
        self.with_hour(hour24_from_12(hour_12(self.value.hour()), pm))
    }
}

/// The picked local date and time as milliseconds since the epoch.
pub fn picked_ms<Tz: TimeZone>(picked: NaiveDateTime, tz: &Tz) -> Option<u64> {
    to_ms(picked, tz)
}

/// For the views: the same as `tz.timestamp_millis_opt` but total.
pub fn datetime_of<Tz: TimeZone>(ms: u64, tz: &Tz) -> Option<DateTime<Tz>> {
    tz.timestamp_millis_opt(i64::try_from(ms).ok()?).single()
}

/// What a button of a scheduled message does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Edit,
    SendNow,
    Cancel,
    /// Sends a message that was not sent.
    Retry,
    Copy,
    Discard,
}

/// The buttons of a row. A message that was not sent can be copied, tried
/// again or thrown away; it goes back into the composer only in its own room.
pub fn row_actions(failed: bool, this_room: bool) -> &'static [RowAction] {
    use RowAction::{Cancel, Copy, Discard, Edit, Retry, SendNow};
    match (failed, this_room) {
        (false, _) => &[Edit, SendNow, Cancel],
        (true, true) => &[Copy, Edit, Retry, Discard],
        (true, false) => &[Copy, Retry, Discard],
    }
}

/// The line under a message that was not sent: why, and the room it was for
/// when that is not the one on screen.
pub fn failed_detail(reason: &str, room: Option<&str>) -> String {
    match room {
        Some(room) => diddy_i18n::t!(
            "{{room}} · Not sent: {{reason}}",
            room = room,
            reason = reason
        )
        .to_owned(),
        None => diddy_i18n::t!("Not sent: {{reason}}", reason = reason).to_owned(),
    }
}

/// The line under the message of a scheduled send: when it goes out and how.
pub fn queue_detail(time: &str, route: &str, encrypted: bool, own: bool) -> String {
    match (encrypted, own) {
        (false, false) => {
            diddy_i18n::t!("{{time}} · {{route}}", time = time, route = route).to_owned()
        }
        (true, false) => diddy_i18n::t!(
            "{{time}} · {{route}} · encrypted now",
            time = time,
            route = route
        )
        .to_owned(),
        (false, true) => diddy_i18n::t!(
            "{{time}} · {{route}} · scheduled on another device",
            time = time,
            route = route
        )
        .to_owned(),
        (true, true) => diddy_i18n::t!(
            "{{time}} · {{route}} · encrypted now · scheduled on another device",
            time = time,
            route = route
        )
        .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Utc};

    use super::*;

    #[test]
    fn a_failed_message_offers_recovery_and_edit_only_in_its_room() {
        use RowAction::{Cancel, Copy, Discard, Edit, Retry, SendNow};
        assert_eq!(row_actions(false, true), [Edit, SendNow, Cancel]);
        assert_eq!(row_actions(true, true), [Copy, Edit, Retry, Discard]);
        assert_eq!(row_actions(true, false), [Copy, Retry, Discard]);
        assert_eq!(failed_detail("offline", None), "Not sent: offline");
        assert_eq!(
            failed_detail("offline", Some("Lounge")),
            "Lounge · Not sent: offline"
        );
    }

    #[test]
    fn a_scheduled_line_says_when_it_goes_out_and_through_what() {
        assert_eq!(
            queue_detail("Today, 18:00", "Now", false, false),
            "Today, 18:00 · Now"
        );
        assert_eq!(
            queue_detail("Today, 18:00", "Now", true, false),
            "Today, 18:00 · Now · encrypted now"
        );
        assert_eq!(
            queue_detail("Today, 18:00", "When online", false, true),
            "Today, 18:00 · When online · scheduled on another device"
        );
        assert_eq!(
            queue_detail("Today, 18:00", "When online", true, true),
            "Today, 18:00 · When online · encrypted now · scheduled on another device"
        );
    }

    /// 2026-12-10 at the given time in UTC, as milliseconds.
    fn at(day: u32, hour: u32, minute: u32) -> u64 {
        let time = Utc
            .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
            .single()
            .unwrap();
        u64::try_from(time.timestamp_millis()).unwrap()
    }

    fn range(value: u64) -> PickerRange {
        // From the 10th at 14:30 to a year later, like the dialog's.
        PickerRange::new(
            at(10, 14, 30),
            at(10, 14, 30) + 365 * 24 * HOUR_MS,
            value,
            &Utc,
        )
        .unwrap()
    }

    fn ms(naive: NaiveDateTime) -> u64 {
        picked_ms(naive, &Utc).unwrap()
    }

    #[test]
    fn the_menu_offers_an_hour_the_evening_and_the_morning() {
        let picks = quick_picks(at(10, 12, 20) + 31_000, &Utc);
        assert_eq!(
            picks,
            [
                QuickPick {
                    id: QuickPickId::Hour,
                    // To the minute.
                    at_ms: at(10, 13, 20)
                },
                QuickPick {
                    id: QuickPickId::Evening,
                    at_ms: at(10, 18, 0)
                },
                QuickPick {
                    id: QuickPickId::Tomorrow,
                    at_ms: at(11, 9, 0)
                },
            ]
        );
    }

    #[test]
    fn the_evening_is_offered_only_while_it_is_half_an_hour_away() {
        let ids = |now| {
            quick_picks(now, &Utc)
                .iter()
                .map(|pick| pick.id)
                .collect::<Vec<_>>()
        };
        assert!(ids(at(10, 17, 30)).contains(&QuickPickId::Evening));
        assert!(!ids(at(10, 17, 31)).contains(&QuickPickId::Evening));
        assert!(!ids(at(10, 20, 0)).contains(&QuickPickId::Evening));
    }

    #[test]
    fn the_picks_follow_the_local_day() {
        // 23:00 in UTC is already the next day at +02:00.
        let plus_two = FixedOffset::east_opt(2 * 3600).unwrap();
        let now = at(10, 23, 0);
        let tomorrow = quick_picks(now, &plus_two)
            .into_iter()
            .find(|pick| pick.id == QuickPickId::Tomorrow)
            .unwrap();
        // 9:00 on the 12th local is 07:00 UTC.
        assert_eq!(tomorrow.at_ms, at(12, 7, 0));
    }

    #[test]
    fn the_free_choice_starts_at_the_next_full_hour_at_least_an_hour_away() {
        assert_eq!(default_custom_time(at(10, 12, 0), &Utc), at(10, 13, 0));
        assert_eq!(default_custom_time(at(10, 12, 1), &Utc), at(10, 14, 0));
        assert_eq!(default_custom_time(at(10, 12, 59), &Utc), at(10, 14, 0));
        // A half-hour offset keeps to the local hour.
        let india = FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
        assert_eq!(default_custom_time(at(10, 12, 0), &india), at(10, 13, 30));
    }

    #[test]
    fn times_are_worded_like_the_previous_client() {
        let now = at(10, 12, 0);
        let word = |at_ms, hour24| format_send_at(at_ms, now, hour24, &Utc);
        assert_eq!(word(at(10, 18, 0), true), "Today, 18:00");
        assert_eq!(word(at(10, 18, 0), false), "Today, 6:00 PM");
        assert_eq!(word(at(11, 9, 0), true), "Tomorrow, 09:00");
        assert_eq!(word(at(9, 9, 0), false), "Yesterday, 9:00 AM");
        assert_eq!(word(at(17, 9, 5), true), "Thu 17 Dec, 09:05");
        let next_year = u64::try_from(
            Utc.with_ymd_and_hms(2027, 11, 17, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
        )
        .unwrap();
        assert_eq!(word(next_year, true), "Wed 17 Nov 2027, 09:00");
        assert_eq!(
            send_at_parts(at(11, 21, 15), now, false, &Utc),
            ("Tomorrow".to_owned(), "9:15 PM".to_owned())
        );
    }

    #[test]
    fn midnight_and_noon_read_right_on_the_12_hour_clock() {
        assert_eq!(hour_12(0), 12);
        assert_eq!(hour_12(12), 12);
        assert_eq!(hour_12(13), 1);
        assert_eq!(hour24_from_12(12, false), 0);
        assert_eq!(hour24_from_12(12, true), 12);
        assert_eq!(hour24_from_12(1, true), 13);
        assert_eq!(hour24_from_12(11, false), 11);
    }

    #[test]
    fn months_have_their_lengths() {
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2028, 2), 29);
        assert_eq!(days_in_month(2026, 12), 31);
        assert_eq!(days_in_month(2026, 4), 30);
    }

    #[test]
    fn a_day_keeps_the_time_and_stays_in_range() {
        let picker = range(at(15, 9, 45));
        assert_eq!(ms(picker.with_day(20)), at(20, 9, 45));
        // The 10th at 09:45 is before the earliest time: clamped to it.
        assert_eq!(ms(picker.with_day(10)), at(10, 14, 30));
        assert!(picker.day_disabled(9));
        assert!(!picker.day_disabled(10));
    }

    #[test]
    fn a_month_keeps_the_day_where_the_month_has_it() {
        // January 31st, then February: the 28th.
        let jan = PickerRange::new(
            at(10, 0, 0),
            at(10, 0, 0) + 400 * 24 * HOUR_MS,
            ms(NaiveDate::from_ymd_opt(2027, 1, 31)
                .unwrap()
                .and_hms_opt(8, 0, 0)
                .unwrap()),
            &Utc,
        )
        .unwrap();
        let feb = jan.with_month_and_year(2, 2027);
        assert_eq!(feb.date(), NaiveDate::from_ymd_opt(2027, 2, 28).unwrap());
        assert_eq!(feb.hour(), 8);
    }

    #[test]
    fn months_and_years_outside_the_range_are_disabled() {
        let picker = range(at(15, 9, 0));
        // This year, December: nothing earlier than December is open.
        assert!(picker.month_disabled(11));
        assert!(!picker.month_disabled(12));
        assert_eq!(picker.year_range(), 2026..=2027);
        // Next year the months run to December, and its days to the 10th.
        let day = |month, day| {
            range(ms(NaiveDate::from_ymd_opt(2027, month, day)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap()))
        };
        assert!(!day(6, 1).month_disabled(1));
        assert!(!day(6, 1).month_disabled(12));
        assert!(!day(12, 10).day_disabled(10));
        assert!(day(12, 10).day_disabled(11));
    }

    #[test]
    fn hours_and_minutes_before_the_earliest_time_are_disabled() {
        let today = range(at(10, 16, 0));
        assert!(today.hour_disabled(13));
        assert!(!today.hour_disabled(14));
        // 14:xx: minutes before :30 are out only in the earliest hour.
        let earliest_hour = range(at(10, 14, 45));
        assert!(earliest_hour.minute_disabled(29));
        assert!(!earliest_hour.minute_disabled(30));
        assert!(!today.minute_disabled(0));
        // Tomorrow everything is open.
        let tomorrow = range(at(11, 3, 0));
        assert!(!tomorrow.hour_disabled(0));
        assert!(!tomorrow.minute_disabled(0));
    }

    #[test]
    fn the_period_follows_the_range() {
        // Earliest 14:30: AM is out today.
        let today = range(at(10, 16, 0));
        assert!(today.period_disabled(false));
        assert!(!today.period_disabled(true));
        assert!(!range(at(11, 16, 0)).period_disabled(false));
    }

    #[test]
    fn hours_minutes_and_period_change_one_part_each() {
        let picker = range(at(12, 9, 15));
        assert_eq!(ms(picker.with_hour(17)), at(12, 17, 15));
        assert_eq!(ms(picker.with_minute(50)), at(12, 9, 50));
        // 12 hour clock: 9 AM, pick 4 stays AM; then PM.
        assert_eq!(ms(picker.with_hour_12(4)), at(12, 4, 15));
        assert_eq!(ms(picker.with_period(true)), at(12, 21, 15));
        let evening = range(at(12, 21, 15));
        assert_eq!(ms(evening.with_period(false)), at(12, 9, 15));
        assert_eq!(ms(evening.with_hour_12(12)), at(12, 12, 15));
    }

    #[test]
    fn a_change_never_leaves_the_range() {
        // The earliest time on the 10th is 14:30.
        let picker = range(at(10, 20, 0));
        assert_eq!(ms(picker.with_hour(3)), at(10, 14, 30));
        assert_eq!(ms(picker.with_minute(0)), at(10, 20, 0));
        let on_first_hour = range(at(10, 14, 45));
        assert_eq!(ms(on_first_hour.with_minute(5)), at(10, 14, 30));
    }
}
