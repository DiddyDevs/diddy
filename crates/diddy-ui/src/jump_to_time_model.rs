//! The rules of the "Jump to Time" dialog (#208), as the previous client's
//! `features/room/jump-to-time/JumpToTime.tsx` has them: the range the
//! pickers offer, the presets and the wording of the chosen moment. Local
//! time, with the time zone as an argument to be testable; the view passes
//! `chrono::Local`.

use chrono::{Days, NaiveTime, TimeZone};

use crate::send_later_model::{datetime_of, local, to_ms};
use crate::timeline_model::clock_label_with;

/// 2014-01-01 UTC: no Matrix room is older. The earliest moment offered
/// while the room's creation time is unknown.
pub const MATRIX_EPOCH_MS: u64 = 1_388_534_400_000;

/// A preset chip of the dialog, in the previous client's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpPreset {
    Today,
    Yesterday,
    Beginning,
}

impl JumpPreset {
    /// The previous client's wording (`room.jumpToTime` in `en.json`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Beginning => "Beginning",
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

/// The presets and the moments they choose: the start of today and of
/// yesterday, while the room is older than that, and the room's creation.
pub fn presets<Tz: TimeZone>(now: u64, created_ms: Option<u64>, tz: &Tz) -> Vec<(JumpPreset, u64)> {
    let first = earliest(created_ms, now);
    let midnight = |days_back: u64| {
        let day = local(now, tz)?
            .date()
            .checked_sub_days(Days::new(days_back))?;
        to_ms(day.and_time(NaiveTime::MIN), tz)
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

/// The date chip's wording: "11 December 2026" (the previous client's
/// `D MMMM YYYY`).
pub fn date_label<Tz: TimeZone>(at: u64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    datetime_of(at, tz).map_or_else(String::new, |time| time.format("%-d %B %Y").to_string())
}

/// The time chip's wording: "18:05" or "6:05 PM".
pub fn time_label<Tz: TimeZone>(at: u64, hour24: bool, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    datetime_of(at, tz).map_or_else(String::new, |time| clock_label_with(&time, hour24))
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Utc};

    use super::*;

    fn at<Tz: TimeZone>(tz: &Tz, day: u32, hour: u32, minute: u32) -> u64 {
        let time = tz
            .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
            .single()
            .unwrap();
        u64::try_from(time.timestamp_millis()).unwrap()
    }

    #[test]
    fn presets_start_at_local_midnight_and_skip_days_before_the_room() {
        let berlin = FixedOffset::east_opt(3600).unwrap();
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
        let now = at(&Utc, 11, 12, 0);
        let created = at(&Utc, 1, 9, 0);
        assert_eq!(clamp_choice(now + 1, Some(created), now), now);
        assert_eq!(clamp_choice(0, Some(created), now), created);
        assert_eq!(
            clamp_choice(at(&Utc, 5, 0, 0), Some(created), now),
            at(&Utc, 5, 0, 0)
        );
        assert_eq!(clamp_choice(0, None, now), MATRIX_EPOCH_MS);
        // A creation time ahead of the clock does not invert the range.
        assert_eq!(earliest(Some(now + 5), now), now);
    }

    #[test]
    fn the_chips_use_the_old_wording() {
        let moment = at(&Utc, 11, 18, 5);
        assert_eq!(date_label(moment, &Utc), "11 December 2026");
        assert_eq!(time_label(moment, true, &Utc), "18:05");
        assert_eq!(time_label(moment, false, &Utc), "6:05 PM");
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
