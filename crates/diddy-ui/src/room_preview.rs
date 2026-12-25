//! What a conversation's row says besides its name: who wrote what last, and
//! when. Kept free of GPUI so the wording can be tested.

use chrono::{DateTime, Datelike as _, Local, NaiveDate, TimeZone};
use diddy_core::{LatestMessage, PreviewText, dates};

use crate::timeline_model::{clock_label_with, time_in};

/// The last message on one line: "You: see you there", "Mia: Photo". A direct
/// chat does not repeat the name its row already shows.
pub fn preview_line(message: &LatestMessage) -> String {
    let text = match &message.text {
        // Without "File:", which would be a second colon after the name.
        PreviewText::File(Some(name)) => format!("📎 {name}"),
        text => text.to_plain(),
    };
    if message.failed {
        return diddy_i18n::t!("Not sent: {{text}}", text = text);
    }
    if message.own {
        return diddy_i18n::t!("You: {{text}}", text = text);
    }
    match &message.sender_name {
        Some(name) => format!("{name}: {text}"),
        None => text,
    }
}

/// Today's date and the clock's format, read once for all rows of a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowClock {
    today: NaiveDate,
    hour24: bool,
}

impl RowClock {
    pub fn now(hour24: bool) -> Self {
        Self {
            today: Local::now().date_naive(),
            hour24,
        }
    }

    /// When a message was sent, in as few letters as say it: the clock today,
    /// then "Yesterday", the weekday for a week, the day and month for this
    /// year and the whole date before that.
    pub fn label(&self, at_ms: u64) -> String {
        self.label_in(at_ms, &Local)
    }

    fn label_in<Tz: TimeZone>(&self, at_ms: u64, tz: &Tz) -> String
    where
        Tz::Offset: std::fmt::Display,
    {
        time_in(at_ms, tz).map_or_else(String::new, |time| self.label_of(&time))
    }

    fn label_of<Tz: TimeZone>(&self, time: &DateTime<Tz>) -> String
    where
        Tz::Offset: std::fmt::Display,
    {
        let date = time.date_naive();
        match self.today.signed_duration_since(date).num_days() {
            // The sender's clock may be ahead.
            ..=0 => clock_label_with(time, self.hour24),
            1 => diddy_i18n::t!("Yesterday").to_owned(),
            2..=6 => dates::short_weekday_name(date.weekday().num_days_from_sunday()).to_owned(),
            _ if date.year() == self.today.year() => diddy_i18n::t!(
                "{{day}} {{month}}",
                day = date.day(),
                month = dates::short_month_name(date.month())
            ),
            _ => dates::short_date(date.year(), date.month(), date.day()),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn message(text: PreviewText) -> LatestMessage {
        LatestMessage {
            own: false,
            sender_name: None,
            at_ms: 0,
            text,
            failed: false,
            trust: None,
        }
    }

    #[test]
    fn the_line_says_who_wrote_unless_the_row_does() {
        let direct = message(PreviewText::Written("hi".into()));
        assert_eq!(preview_line(&direct), "hi");
        let group = LatestMessage {
            sender_name: Some("Mia".into()),
            ..message(PreviewText::Photo(None))
        };
        assert_eq!(preview_line(&group), "Mia: Photo");
        let file = LatestMessage {
            sender_name: Some("Mia".into()),
            ..message(PreviewText::File(Some("plan.pdf".into())))
        };
        assert_eq!(preview_line(&file), "Mia: 📎 plan.pdf");
        let own = LatestMessage {
            own: true,
            ..message(PreviewText::Voice)
        };
        assert_eq!(preview_line(&own), "You: Voice message");
        let failed = LatestMessage {
            failed: true,
            ..own
        };
        assert_eq!(preview_line(&failed), "Not sent: Voice message");
    }

    #[test]
    fn the_time_gets_shorter_words_the_older_it_is() {
        let clock = |hour24| RowClock {
            today: NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(),
            hour24,
        };
        let at = |y, m, d| Utc.with_ymd_and_hms(y, m, d, 14, 5, 0).unwrap();
        assert_eq!(clock(true).label_of(&at(2026, 12, 23)), "14:05");
        assert_eq!(clock(false).label_of(&at(2026, 12, 23)), "2:05 PM");
        assert_eq!(clock(true).label_of(&at(2026, 12, 24)), "14:05");
        assert_eq!(clock(true).label_of(&at(2026, 12, 22)), "Yesterday");
        assert_eq!(clock(true).label_of(&at(2026, 12, 21)), "Mon");
        assert_eq!(clock(true).label_of(&at(2026, 12, 17)), "Thu");
        assert_eq!(clock(true).label_of(&at(2026, 12, 16)), "16 Dec");
        assert_eq!(clock(true).label_of(&at(2025, 12, 30)), "30 Dec 2025");
    }

    #[test]
    fn a_time_past_the_year_9999_has_no_label() {
        let clock = RowClock {
            today: NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(),
            hour24: true,
        };
        for hours in [14, -12, 0] {
            let tz = chrono::FixedOffset::east_opt(hours * 3600).unwrap();
            for ms in [0, 1, 253_402_300_799_999] {
                assert!(!clock.label_in(ms, &tz).is_empty());
            }
            for ms in [
                253_402_300_800_000,
                8_210_266_876_740_000,
                8_210_266_876_799_999,
                8_210_266_876_800_000,
                i64::MAX as u64,
                u64::MAX,
            ] {
                assert_eq!(clock.label_in(ms, &tz), "");
                assert_eq!(clock.label(ms), "");
            }
        }
    }
}
