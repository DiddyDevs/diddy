use jiff::ToSpan as _;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use crate::send_later_model::{local, to_ms};
use crate::timeline_model::clock_label_with;

/// 2014-01-01 UTC: no Matrix room is older. The earliest moment offered
/// while the room's creation time is unknown.
pub const MATRIX_EPOCH_MS: u64 = 1_388_534_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpPreset {
    Today,
    Yesterday,
    Beginning,
}

impl JumpPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Today => diddy_i18n::t!("Today"),
            Self::Yesterday => diddy_i18n::t!("Yesterday"),
            Self::Beginning => diddy_i18n::t!("Beginning"),
        }
    }
}

/// The earliest moment the dialog offers: the room's creation, else
/// [`MATRIX_EPOCH_MS`]; never after `now`.
pub fn earliest(created_ms: Option<u64>, now: u64) -> u64 {
    created_ms.unwrap_or(MATRIX_EPOCH_MS).min(now)
}

/// `value` within what the dialog offers: from [`earliest`] to `now`.
pub fn clamp_choice(value: u64, created_ms: Option<u64>, now: u64) -> u64 {
    value.clamp(earliest(created_ms, now), now)
}

/// The moment a click in the pickers chose: the start of the minute they show.
/// The dialog opens in the middle of one, whose earlier messages would be
/// skipped otherwise.
pub fn picked_minute(picked: DateTime, tz: &TimeZone) -> Option<u64> {
    let minute = picked.with().second(0).subsec_nanosecond(0).build().ok()?;
    to_ms(minute, tz)
}

/// The presets and the moments they choose: the start of today and of
/// yesterday, while the room is older than that, and the room's creation.
pub fn presets(now: u64, created_ms: Option<u64>, tz: &TimeZone) -> Vec<(JumpPreset, u64)> {
    let first = earliest(created_ms, now);
    let midnight = |days_back: i64| {
        let day = local(now, tz)?.date().checked_sub(days_back.days()).ok()?;
        to_ms(day.at(0, 0, 0, 0), tz)
    };
    let mut presets = Vec::with_capacity(3);
    for (preset, days_back) in [(JumpPreset::Today, 0), (JumpPreset::Yesterday, 1)] {
        if let Some(at) = midnight(days_back).filter(|&at| first < at) {
            presets.push((preset, at));
        }
    }
    presets.push((JumpPreset::Beginning, first));
    presets
}

pub fn date_label(at: u64, tz: &TimeZone) -> String {
    crate::timeline_model::time_in(at, tz).map_or_else(String::new, |time| {
        let (year, month, day) = crate::timeline_model::parts(time.date());
        diddy_core::dates::long_date(year, month, day)
    })
}

/// The time chip's wording: "18:05" or "6:05 PM".
pub fn time_label(at: u64, hour24: bool, tz: &TimeZone) -> String {
    crate::timeline_model::time_in(at, tz)
        .map_or_else(String::new, |time| clock_label_with(&time, hour24))
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;
    use jiff::tz::Offset;

    use super::*;

    fn at(tz: &TimeZone, day: i8, hour: i8, minute: i8) -> u64 {
        to_ms(date(2026, 12, day).at(hour, minute, 0, 0), tz).unwrap()
    }

    #[test]
    fn presets_start_at_local_midnight_and_skip_days_before_the_room() {
        let berlin = TimeZone::fixed(Offset::constant(1));
        let now = at(&berlin, 11, 0, 30);
        let created = at(&berlin, 1, 9, 0);
        assert_eq!(
            presets(now, Some(created), &berlin),
            [
                (JumpPreset::Today, at(&berlin, 11, 0, 0)),
                (JumpPreset::Yesterday, at(&berlin, 10, 0, 0)),
                (JumpPreset::Beginning, created),
            ]
        );
        // A room made yesterday afternoon has no "Yesterday".
        let fresh = at(&berlin, 10, 15, 0);
        assert_eq!(
            presets(now, Some(fresh), &berlin),
            [
                (JumpPreset::Today, at(&berlin, 11, 0, 0)),
                (JumpPreset::Beginning, fresh)
            ]
        );
        // One made today only has its beginning.
        let today = at(&berlin, 11, 0, 10);
        assert_eq!(
            presets(now, Some(today), &berlin),
            [(JumpPreset::Beginning, today)]
        );
        // Unknown creation: back to the first Matrix rooms.
        assert_eq!(
            presets(now, None, &berlin)[2],
            (JumpPreset::Beginning, MATRIX_EPOCH_MS)
        );
    }

    #[test]
    fn the_choice_stays_between_the_room_and_now() {
        let now = at(&TimeZone::UTC, 11, 12, 0);
        let created = at(&TimeZone::UTC, 1, 9, 0);
        assert_eq!(clamp_choice(now + 1, Some(created), now), now);
        assert_eq!(clamp_choice(0, Some(created), now), created);
        assert_eq!(
            clamp_choice(at(&TimeZone::UTC, 5, 0, 0), Some(created), now),
            at(&TimeZone::UTC, 5, 0, 0)
        );
        assert_eq!(clamp_choice(0, None, now), MATRIX_EPOCH_MS);
        // A creation time ahead of the clock does not invert the range.
        assert_eq!(earliest(Some(now + 5), now), now);
    }

    #[test]
    fn a_picked_time_starts_with_its_minute() {
        let opened = at(&TimeZone::UTC, 11, 18, 5) + 33_120;
        let shown = local(opened, &TimeZone::UTC).unwrap();
        assert_eq!(
            picked_minute(shown, &TimeZone::UTC),
            Some(at(&TimeZone::UTC, 11, 18, 5))
        );
    }

    #[test]
    fn the_chips_use_the_old_wording() {
        let moment = at(&TimeZone::UTC, 11, 18, 5);
        assert_eq!(date_label(moment, &TimeZone::UTC), "11 December 2026");
        assert_eq!(time_label(moment, true, &TimeZone::UTC), "18:05");
        assert_eq!(time_label(moment, false, &TimeZone::UTC), "6:05 PM");
        let labels: Vec<_> = [
            JumpPreset::Today,
            JumpPreset::Yesterday,
            JumpPreset::Beginning,
        ]
        .map(JumpPreset::label)
        .to_vec();
        assert_eq!(labels, ["Today", "Yesterday", "Beginning"]);
    }
}
