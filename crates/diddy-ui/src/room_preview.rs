//! What a conversation's row says besides its name: who wrote what last, and
//! when. Kept free of GPUI so the wording can be tested.

use diddy_core::{LatestMessage, PreviewText, dates};
use jiff::ZonedDateTime;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::send_later_model::days_between;
use crate::timeline_model::{clock_label_with, parts, time_in, today, weekday};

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
    today: Date,
    hour24: bool,
}

impl RowClock {
    pub fn now(hour24: bool) -> Self {
        Self {
            today: today(),
            hour24,
        }
    }

    /// When a message was sent, in as few letters as say it: the clock today,
    /// then "Yesterday", the weekday for a week, the day and month for this
    /// year and the whole date before that.
    pub fn label(&self, at_ms: u64) -> String {
        self.label_in(at_ms, &TimeZone::system())
    }

    fn label_in(&self, at_ms: u64, tz: &TimeZone) -> String {
        time_in(at_ms, tz).map_or_else(String::new, |time| self.label_of(&time))
    }

    fn label_of(&self, time: &ZonedDateTime) -> String {
        let date = time.date();
        let (year, month, day) = parts(date);
        match days_between(date, self.today) {
            // The sender's clock may be ahead.
            ..=0 => clock_label_with(time, self.hour24),
            1 => diddy_i18n::t!("Yesterday").to_owned(),
            2..=6 => dates::short_weekday_name(weekday(date)).to_owned(),
            _ if date.year() == self.today.year() => diddy_i18n::t!(
                "{{day}} {{month}}",
                day = day,
                month = dates::short_month_name(month)
            ),
            _ => dates::short_date(year, month, day),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;
    use jiff::tz::Offset;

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
            today: date(2026, 12, 23),
            hour24,
        };
        let at = |y, m, d| {
            let time = date(y, m, d).at(14, 5, 0, 0);
            time.to_zoned_datetime(TimeZone::UTC).unwrap()
        };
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
            today: date(2026, 12, 23),
            hour24: true,
        };
        for hours in [14, -12, 0] {
            let tz = TimeZone::fixed(Offset::constant(hours));
            for ms in [0, 1, 253_402_207_200_999] {
                assert!(!clock.label_in(ms, &tz).is_empty());
            }
            for ms in [
                253_402_207_201_000,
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
