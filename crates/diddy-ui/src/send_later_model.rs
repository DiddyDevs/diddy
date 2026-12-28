use jiff::civil::{Date, DateTime, date};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{ToSpan as _, ZonedDateTime};

use crate::timeline_model::{clock_label_with, time_in};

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

pub(crate) fn local(ms: u64, tz: &TimeZone) -> Option<DateTime> {
    Some(datetime_of(ms, tz)?.datetime())
}

pub(crate) fn to_ms(local: DateTime, tz: &TimeZone) -> Option<u64> {
    // A time that does not exist (the hour skipped by daylight saving) is
    // taken an hour later; an ambiguous one is the earlier of the two.
    let found = tz.to_ambiguous_zoned_datetime(local);
    let found = match found.offset() {
        AmbiguousOffset::Gap { .. } => {
            tz.to_ambiguous_zoned_datetime(local.checked_add(1.hour()).ok()?)
        }
        _ => found,
    };
    let time = found.earlier().ok()?;
    u64::try_from(time.timestamp().as_millisecond()).ok()
}

fn start_of_minute(ms: u64) -> u64 {
    ms / MINUTE_MS * MINUTE_MS
}

/// The time at `hour:00` local time, `days_ahead` days after the day of `now`.
fn at_local_hour(now: u64, days_ahead: i64, hour: u32, tz: &TimeZone) -> Option<u64> {
    let day = local(now, tz)?.date().checked_add(days_ahead.days()).ok()?;
    to_ms(day.at(i8::try_from(hour).ok()?, 0, 0, 0), tz)
}

/// The quick picks of the menu: in one hour, today at 18:00 (only while that
/// is at least half an hour away) and tomorrow at 9:00.
pub fn quick_picks(now: u64, tz: &TimeZone) -> Vec<QuickPick> {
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
pub fn default_custom_time(now: u64, tz: &TimeZone) -> u64 {
    let soonest = now + HOUR_MS;
    let Some(at) = local(soonest, tz) else {
        return soonest;
    };
    let on_the_hour = at.minute() == 0 && at.second() == 0 && at.subsec_nanosecond() == 0;
    if on_the_hour {
        return soonest;
    }
    let truncated = at.date().at(at.hour(), 0, 0, 0).checked_add(1.hour()).ok();
    truncated
        .and_then(|next| to_ms(next, tz))
        .unwrap_or(soonest)
}

fn day_index(ms: u64, tz: &TimeZone) -> Option<i64> {
    let day: Date = local(ms, tz)?.date();
    Some(days_between(date(1970, 1, 1), day))
}

/// The days from `from` to `to`.
pub(crate) fn days_between(from: Date, to: Date) -> i64 {
    // Days are the largest unit of the difference of two dates.
    from.until(to).map_or(0, |span| i64::from(span.get_days()))
}

/// The day and the time of a send time: (`Today`, `6:00 PM`) or
/// (`Mon 17 Nov`, `09:00`), with the year when it is not this one.
pub fn send_at_parts(at: u64, now: u64, hour24: bool, tz: &TimeZone) -> (String, String) {
    let (Some(when), Some(today), Some(day), Some(now_day)) = (
        datetime_of(at, tz),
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
            u32::from(when.weekday().to_sunday_zero_offset().unsigned_abs()),
            u32::from(when.day().unsigned_abs()),
            u32::from(when.month().unsigned_abs()),
            (when.year() != today.year()).then(|| i32::from(when.year())),
        ),
    };
    (label, clock)
}

/// "Today, 18:00", "Tomorrow, 09:00", "Mon 17 Nov, 09:00".
pub fn format_send_at(at: u64, now: u64, hour24: bool, tz: &TimeZone) -> String {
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
    first_of(year, month).map_or(30, |first| u32::from(first.days_in_month().unsigned_abs()))
}

/// The first day of a month, `None` for one that no calendar has.
fn first_of(year: i32, month: u32) -> Option<Date> {
    Date::new(i16::try_from(year).ok()?, i8::try_from(month).ok()?, 1).ok()
}

/// The year, month and day of a date as the picker counts them.
pub fn day_of(time: DateTime) -> (i32, u32, u32) {
    (
        i32::from(time.year()),
        u32::from(time.month().unsigned_abs()),
        u32::from(time.day().unsigned_abs()),
    )
}

/// The hour (of 24) and the minute of a time as the picker counts them.
pub fn clock_of(time: DateTime) -> (u32, u32) {
    (
        u32::from(time.hour().unsigned_abs()),
        u32::from(time.minute().unsigned_abs()),
    )
}

/// The range the picker lets the user choose from, and the choice, as local
/// date and time.
#[derive(Clone, Copy, Debug)]
pub struct PickerRange {
    pub min: DateTime,
    pub max: DateTime,
    pub value: DateTime,
}

impl PickerRange {
    pub fn new(min: u64, max: u64, value: u64, tz: &TimeZone) -> Option<Self> {
        Some(Self {
            min: local(min, tz)?,
            max: local(max, tz)?,
            value: local(value, tz)?,
        })
    }

    fn clamped(&self, candidate: DateTime) -> DateTime {
        candidate.clamp(self.min, self.max)
    }

    pub fn year_range(&self) -> std::ops::RangeInclusive<i32> {
        i32::from(self.min.year())..=i32::from(self.max.year())
    }

    pub fn day_disabled(&self, day: u32) -> bool {
        let (y, m, _) = day_of(self.value);
        let (min, max) = (day_of(self.min), day_of(self.max));
        let before = (y, m) == (min.0, min.1) && day < min.2;
        let after = (y, m) == (max.0, max.1) && day > max.2;
        before || after
    }

    pub fn month_disabled(&self, month: u32) -> bool {
        let y = day_of(self.value).0;
        let (min, max) = (day_of(self.min), day_of(self.max));
        let before = y == min.0 && month < min.1;
        let after = y == max.0 && month > max.1;
        before || after
    }

    /// An hour on the 24 hour clock.
    pub fn hour_disabled(&self, hour: u32) -> bool {
        let day = self.value.date();
        (day == self.min.date() && hour < clock_of(self.min).0)
            || (day == self.max.date() && hour > clock_of(self.max).0)
    }

    pub fn minute_disabled(&self, minute: u32) -> bool {
        let (day, hour) = (self.value.date(), clock_of(self.value).0);
        let (min, max) = (clock_of(self.min), clock_of(self.max));
        (day == self.min.date() && hour == min.0 && minute < min.1)
            || (day == self.max.date() && hour == max.0 && minute > max.1)
    }

    pub fn period_disabled(&self, pm: bool) -> bool {
        let day = self.value.date();
        (day == self.min.date() && !pm && clock_of(self.min).0 >= 12)
            || (day == self.max.date() && pm && clock_of(self.max).0 < 12)
    }

    pub fn with_day(&self, day: u32) -> DateTime {
        let (year, month, _) = day_of(self.value);
        let date = first_of(year, month)
            .zip(i8::try_from(day).ok())
            .and_then(|(first, day)| Date::new(first.year(), first.month(), day).ok())
            .unwrap_or(self.value.date());
        self.clamped(date.to_datetime(self.value.time()))
    }

    pub fn with_month_and_year(&self, month: u32, year: i32) -> DateTime {
        let day = day_of(self.value).2.min(days_in_month(year, month));
        let date = first_of(year, month)
            .zip(i8::try_from(day).ok())
            .and_then(|(first, day)| Date::new(first.year(), first.month(), day).ok())
            .unwrap_or(self.value.date());
        self.clamped(date.to_datetime(self.value.time()))
    }

    pub fn with_hour(&self, hour24: u32) -> DateTime {
        let time = i8::try_from(hour24.min(23))
            .ok()
            .and_then(|hour| self.value.time().with().hour(hour).build().ok());
        self.clamped(time.map_or(self.value, |time| self.value.date().to_datetime(time)))
    }

    /// An hour of the 12 hour clock keeps the period of the choice.
    pub fn with_hour_12(&self, hour: u32) -> DateTime {
        self.with_hour(hour24_from_12(hour, clock_of(self.value).0 >= 12))
    }

    pub fn with_minute(&self, minute: u32) -> DateTime {
        let time = i8::try_from(minute.min(59))
            .ok()
            .and_then(|minute| self.value.time().with().minute(minute).build().ok());
        self.clamped(time.map_or(self.value, |time| self.value.date().to_datetime(time)))
    }

    pub fn with_period(&self, pm: bool) -> DateTime {
        self.with_hour(hour24_from_12(hour_12(clock_of(self.value).0), pm))
    }
}

/// The picked local date and time as milliseconds since the epoch.
pub fn picked_ms(picked: DateTime, tz: &TimeZone) -> Option<u64> {
    to_ms(picked, tz)
}

/// For the views: see [`time_in`].
pub fn datetime_of(ms: u64, tz: &TimeZone) -> Option<ZonedDateTime> {
    time_in(ms, tz)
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
    use jiff::tz::Offset;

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
    fn at(day: i8, hour: i8, minute: i8) -> u64 {
        in_utc(
            date(2026, 12, 1)
                .at(0, 0, 0, 0)
                .with()
                .day(day)
                .hour(hour)
                .minute(minute)
                .build(),
        )
    }

    fn in_utc(time: Result<DateTime, jiff::Error>) -> u64 {
        to_ms(time.unwrap(), &TimeZone::UTC).unwrap()
    }

    /// The zone `seconds` east of UTC.
    fn east(seconds: i32) -> TimeZone {
        TimeZone::fixed(Offset::from_seconds(seconds).unwrap())
    }

    fn range(value: u64) -> PickerRange {
        // From the 10th at 14:30 to a year later, like the dialog's.
        PickerRange::new(
            at(10, 14, 30),
            at(10, 14, 30) + 365 * 24 * HOUR_MS,
            value,
            &TimeZone::UTC,
        )
        .unwrap()
    }

    fn ms(naive: DateTime) -> u64 {
        picked_ms(naive, &TimeZone::UTC).unwrap()
    }

    #[test]
    fn the_menu_offers_an_hour_the_evening_and_the_morning() {
        let picks = quick_picks(at(10, 12, 20) + 31_000, &TimeZone::UTC);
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
            quick_picks(now, &TimeZone::UTC)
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
        let plus_two = east(2 * 3600);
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
        assert_eq!(
            default_custom_time(at(10, 12, 0), &TimeZone::UTC),
            at(10, 13, 0)
        );
        assert_eq!(
            default_custom_time(at(10, 12, 1), &TimeZone::UTC),
            at(10, 14, 0)
        );
        assert_eq!(
            default_custom_time(at(10, 12, 59), &TimeZone::UTC),
            at(10, 14, 0)
        );
        // A half-hour offset keeps to the local hour.
        let india = east(5 * 3600 + 1800);
        assert_eq!(default_custom_time(at(10, 12, 0), &india), at(10, 13, 30));
    }

    #[test]
    fn times_are_worded_like_the_previous_client() {
        let now = at(10, 12, 0);
        let word = |at_ms, hour24| format_send_at(at_ms, now, hour24, &TimeZone::UTC);
        assert_eq!(word(at(10, 18, 0), true), "Today, 18:00");
        assert_eq!(word(at(10, 18, 0), false), "Today, 6:00 PM");
        assert_eq!(word(at(11, 9, 0), true), "Tomorrow, 09:00");
        assert_eq!(word(at(9, 9, 0), false), "Yesterday, 9:00 AM");
        assert_eq!(word(at(17, 9, 5), true), "Thu 17 Dec, 09:05");
        let next_year = ms(date(2027, 11, 17).at(9, 0, 0, 0));
        assert_eq!(word(next_year, true), "Wed 17 Nov 2027, 09:00");
        assert_eq!(
            send_at_parts(at(11, 21, 15), now, false, &TimeZone::UTC),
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
            ms(date(2027, 1, 31).at(8, 0, 0, 0)),
            &TimeZone::UTC,
        )
        .unwrap();
        let feb = jan.with_month_and_year(2, 2027);
        assert_eq!(feb.date(), date(2027, 2, 28));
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
        let day = |month, day| range(ms(date(2027, month, day).at(9, 0, 0, 0)));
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

    #[test]
    fn a_time_the_clocks_skip_or_repeat_is_still_a_time() {
        // Central Europe: at 2:00 on 28 March 2027 the clocks jump to 3:00, at 3:00 on
        // 31 October they go back to 2:00.
        let berlin = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        let skipped = to_ms(date(2027, 3, 28).at(2, 30, 0, 0), &berlin);
        assert_eq!(skipped, Some(ms(date(2027, 3, 28).at(1, 30, 0, 0))));
        let twice = to_ms(date(2027, 10, 31).at(2, 30, 0, 0), &berlin);
        assert_eq!(twice, Some(ms(date(2027, 10, 31).at(0, 30, 0, 0))));
    }
}
