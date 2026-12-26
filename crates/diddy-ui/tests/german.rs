//! Dates shown by diddy-ui follow the interface language (#824). A test binary
//! of its own: the language is the whole process's, and the unit tests next to
//! the code expect English.

use chrono::{NaiveDate, TimeZone, Utc};
use diddy_core::SearchOrder;
use diddy_ui::jump_to_time_model::date_label;
use diddy_ui::link_card_model::post_date_label;
use diddy_ui::search_model::order_label;
use diddy_ui::send_later_model::format_send_at;
use diddy_ui::state_rows_model::created_by_line;
use diddy_ui::timeline_model::{day_label, header_time_label, short_date_label};

#[test]
fn dates_are_worded_in_the_language_on_screen() {
    assert_eq!(diddy_i18n::select("de"), "de");
    let day = |year, month, day| NaiveDate::from_ymd_opt(year, month, day).expect("a date");
    let at = |month, date| {
        Utc.with_ymd_and_hms(2026, month, date, 9, 5, 0)
            .single()
            .expect("a time")
    };
    let ms = |month, date| u64::try_from(at(month, date).timestamp_millis()).expect("after 1970");
    let today = day(2027, 1, 20);

    // Day dividers and the thread list, the jump dialog, the line under a
    // room's name.
    assert_eq!(day_label(day(2026, 3, 5), today), "5. März 2026");
    assert_eq!(date_label(ms(12, 22), &Utc), "22. Dezember 2026");
    assert_eq!(
        created_by_line("ava", &at(12, 22)),
        "Erstellt von @ava am 22. Dezember 2026 9:05 AM"
    );

    // Scheduled messages, all twelve short names.
    let names = [
        "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.",
        "Dez.",
    ];
    for (month, name) in (1..).zip(names) {
        let label = format_send_at(ms(month, 1), ms(1, 15), true, &Utc);
        assert!(label.contains(&format!(" 1. {name}")), "{label}");
    }
    assert_eq!(
        format_send_at(ms(12, 22), ms(1, 15), true, &Utc),
        "Di., 22. Dez., 09:05"
    );
    let next_year = u64::try_from(
        Utc.with_ymd_and_hms(2027, 3, 1, 9, 5, 0)
            .single()
            .expect("a time")
            .timestamp_millis(),
    )
    .expect("after 1970");
    assert_eq!(
        format_send_at(next_year, ms(1, 15), true, &Utc),
        "Mo., 1. März 2027, 09:05"
    );

    // A post on X, and the date format of the settings.
    assert_eq!(
        post_date_label(&Utc, at(3, 5).timestamp(), false).as_deref(),
        Some("9:05 AM · 5. März 2026")
    );
    assert_eq!(
        post_date_label(&Utc, at(3, 5).timestamp(), true).as_deref(),
        Some("09:05 · 5. März 2026")
    );
    assert_eq!(
        short_date_label(day(2026, 3, 5), "D MMM YYYY"),
        "5. März 2026"
    );
    assert_eq!(
        header_time_label(&at(3, 5), today, true, "ddd, D MMM"),
        "Do., 5 März 09:05"
    );

    // One English word, two German ones: the order of the message search is
    // not the emoji picker's list of recent ones.
    assert_eq!(order_label(SearchOrder::Recent), "Neueste zuerst");
    assert_eq!(diddy_i18n::t!("Recent"), "Zuletzt verwendet");
}
