//! UTC calendar arithmetic, so the release tooling needs no date crate.
//! Days are counted from 1970-01-01 (algorithms from Howard Hinnant's `chrono`-compatible
//! date library).

use anyhow::{Context, Result, bail};

/// Days since 1970-01-01 for a proleptic Gregorian date.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = (month + 9) % 12; // March = 0
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The `(year, month, day)` of a day count since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `20261119` for a Unix timestamp (seconds), in UTC.
pub fn yyyymmdd(unix_seconds: i64) -> String {
    let (year, month, day) = civil_from_days(unix_seconds.div_euclid(86_400));
    format!("{year:04}{month:02}{day:02}")
}

/// Unix seconds of a GitHub timestamp such as `2026-11-19T10:30:00Z` (UTC only).
pub fn parse_utc_timestamp(raw: &str) -> Result<i64> {
    let invalid = || format!("invalid UTC timestamp {raw:?}");
    let Some(raw) = raw.strip_suffix('Z') else {
        bail!("{}", invalid());
    };
    let (date, time) = raw.split_once('T').with_context(invalid)?;
    let number = |part: Option<&str>| -> Result<i64> {
        part.with_context(invalid)?.parse().with_context(invalid)
    };
    let mut date = date.split('-');
    let (year, month, day) = (
        number(date.next())?,
        number(date.next())?,
        number(date.next())?,
    );
    let mut time = time.split(':');
    let (hour, minute, second) = (
        number(time.next())?,
        number(time.next())?,
        number(time.next())?,
    );
    Ok(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        for days in [-1, 0, 59, 60, 365, 11_016, 11_017, 20_000, 24_000] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
        assert_eq!(civil_from_days(11_016), (2000, 2, 29)); // leap day
    }

    #[test]
    fn formats_the_utc_date() {
        assert_eq!(yyyymmdd(0), "19700101");
        assert_eq!(yyyymmdd(1_795_000_000), "20261118");
        assert_eq!(yyyymmdd(86_399), "19700101");
        assert_eq!(yyyymmdd(86_400), "19700102");
    }

    #[test]
    fn parses_github_timestamps() {
        assert_eq!(parse_utc_timestamp("1970-01-02T00:00:01Z").unwrap(), 86_401);
        assert_eq!(
            parse_utc_timestamp("2026-11-19T10:30:00Z").unwrap(),
            days_from_civil(2026, 11, 19) * 86_400 + 37_800
        );
        assert!(parse_utc_timestamp("2026-11-19T10:30:00+01:00").is_err());
        assert!(parse_utc_timestamp("yesterday").is_err());
    }
}
