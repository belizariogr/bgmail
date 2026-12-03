//! Message dates shown in the list and the reader, in the local time zone.
//!
//! The formatting core works on explicit `NaiveDateTime`s so it is testable
//! without depending on the machine's zone; [`list_date`] / [`full_date`]
//! convert the stored unix seconds with the local offset first.

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Weekday};

use crate::locale::{Key, Language};

/// Local wall-clock time of `unix` seconds (`None` for 0 / out of range).
fn local(unix: i64) -> Option<NaiveDateTime> {
    if unix <= 0 {
        return None;
    }
    Local
        .timestamp_opt(unix, 0)
        .single()
        .map(|time| time.naive_local())
}

/// The wall clock now.
pub fn now_local() -> NaiveDateTime {
    Local::now().naive_local()
}

/// Unix seconds of a local wall-clock time; `None` for one skipped by daylight saving.
pub fn unix_of(time: NaiveDateTime) -> Option<i64> {
    Local
        .from_local_datetime(&time)
        .earliest()
        .map(|time| time.timestamp())
}

/// The names and the order of a language's dates. The patterns are `strftime`'s, with
/// the names here for `%A %a %B %b`; lists of days start on Monday.
pub struct DateText {
    pub months: [&'static str; 12],
    pub months_short: [&'static str; 12],
    pub weekdays: [&'static str; 7],
    pub weekdays_short: [&'static str; 7],
    /// The headings of a calendar's columns.
    pub initials: [&'static str; 7],
    pub first_weekday: Weekday,
    /// "December 2026".
    pub month_title: &'static str,
    /// In the reader, with the time.
    pub full: &'static str,
    /// In a reply's attribution line, as Gmail writes it.
    pub quote: &'static str,
    /// In the list, for this year and for the others.
    pub this_year: &'static str,
    pub other_year: &'static str,
}

impl DateText {
    fn format(&self, time: NaiveDateTime, pattern: &str) -> String {
        let month = time.month0() as usize;
        let day = time.weekday().num_days_from_monday() as usize;
        let pattern = pattern
            .replace("%A", self.weekdays[day])
            .replace("%a", self.weekdays_short[day])
            .replace("%B", self.months[month])
            .replace("%b", self.months_short[month]);
        time.format(&pattern).to_string()
    }
}

/// The day a calendar's weeks start on.
pub fn first_weekday(language: Language) -> Weekday {
    language.dates().first_weekday
}

/// The heading of each weekday's column, from [`first_weekday`].
pub fn weekday_initials(language: Language) -> Vec<String> {
    let first = first_weekday(language).num_days_from_monday() as usize;
    (0..7)
        .map(|offset| language.dates().initials[(first + offset) % 7].to_string())
        .collect()
}

/// "December 2026", the heading of a calendar.
pub fn month_title(month: NaiveDate, language: Language) -> String {
    let dates = language.dates();
    dates.format(month.and_time(NaiveTime::MIN), dates.month_title)
}

/// Compact date for the message list: time today, "Yesterday", weekday within
/// the last week, otherwise the short date in the language's order.
pub fn format_list_date(time: NaiveDateTime, now: NaiveDateTime, language: Language) -> String {
    let days = (now.date() - time.date()).num_days();
    match days {
        0 => time.format("%H:%M").to_string(),
        1 => Key::DateYesterday.tr(language).to_string(),
        2..=6 => weekday(time.weekday().num_days_from_monday(), language).to_string(),
        _ => short_date(time, now, language),
    }
}

/// Full date for the reader header.
pub fn format_full_date(time: NaiveDateTime, language: Language) -> String {
    let dates = language.dates();
    dates.format(time, dates.full)
}

/// "Mon, Nov 2, 2026 at 9:05 AM" / "seg., 2 de nov. de 2026 às 09:05".
pub fn format_quote_date(time: NaiveDateTime, language: Language) -> String {
    let dates = language.dates();
    dates.format(time, dates.quote)
}

fn short_date(time: NaiveDateTime, now: NaiveDateTime, language: Language) -> String {
    let dates = language.dates();
    let pattern = if time.year() == now.year() {
        dates.this_year
    } else {
        dates.other_year
    };
    dates.format(time, pattern)
}

fn weekday(index_from_monday: u32, language: Language) -> &'static str {
    language.dates().weekdays[(index_from_monday as usize).min(6)]
}

/// List date for stored unix seconds; falls back to `fallback` (the legacy
/// `received_at` text of local/demo messages) when the time is unknown.
pub fn list_date(unix: i64, fallback: &str, language: Language) -> String {
    match local(unix) {
        Some(time) => format_list_date(time, Local::now().naive_local(), language),
        None => fallback.to_string(),
    }
}

/// Reader date for stored unix seconds, with the same fallback.
pub fn full_date(unix: i64, fallback: &str, language: Language) -> String {
    match local(unix) {
        Some(time) => format_full_date(time, language),
        None => fallback.to_string(),
    }
}

/// Date of a reply's attribution line, as Gmail writes it (`fallback` for
/// unknown times).
pub fn quote_date(unix: i64, fallback: &str, language: Language) -> String {
    match local(unix) {
        Some(time) => format_quote_date(time, language),
        None => fallback.to_string(),
    }
}

/// Local "HH:MM" of `unix` seconds (empty for unknown times).
pub fn clock_time(unix: i64) -> String {
    local(unix)
        .map(|time| time.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// Unix seconds now.
pub fn now_unix() -> i64 {
    Local::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_words_follow_the_language() {
        let month = NaiveDate::from_ymd_opt(2026, 3, 9).unwrap();
        assert_eq!(month_title(month, Language::English), "March 2026");
        assert_eq!(month_title(month, Language::Portuguese), "Março de 2026");
        assert_eq!(weekday_initials(Language::English).join(""), "SMTWTFS");
        assert_eq!(weekday_initials(Language::Portuguese).join(""), "DSTQQSS");
        assert_eq!(first_weekday(Language::English), Weekday::Sun);
    }

    #[test]
    fn a_local_time_goes_to_unix_and_back() {
        let time = NaiveDate::from_ymd_opt(2026, 12, 3)
            .and_then(|day| day.and_hms_opt(8, 0, 0))
            .unwrap();
        assert_eq!(unix_of(time).and_then(local), Some(time));
        assert!((unix_of(now_local()).unwrap() - now_unix()).abs() <= 3600);
    }

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap()
    }

    #[test]
    fn today_shows_the_time() {
        let now = at(2026, 10, 31, 18, 0);
        assert_eq!(
            format_list_date(at(2026, 10, 31, 9, 5), now, Language::English),
            "09:05"
        );
    }

    #[test]
    fn yesterday_is_localized() {
        let now = at(2026, 10, 31, 0, 30);
        let time = at(2026, 10, 30, 23, 59);
        assert_eq!(format_list_date(time, now, Language::English), "Yesterday");
        assert_eq!(format_list_date(time, now, Language::Portuguese), "Ontem");
    }

    #[test]
    fn last_week_shows_the_weekday() {
        let now = at(2026, 10, 31, 12, 0); // Saturday
        let time = at(2026, 10, 27, 12, 0); // Tuesday
        assert_eq!(format_list_date(time, now, Language::English), "Tuesday");
        assert_eq!(format_list_date(time, now, Language::Portuguese), "Terça");
    }

    #[test]
    fn older_dates_use_short_dates() {
        let now = at(2026, 10, 31, 12, 0);
        assert_eq!(
            format_list_date(at(2026, 3, 4, 8, 0), now, Language::English),
            "Mar 4"
        );
        assert_eq!(
            format_list_date(at(2026, 3, 4, 8, 0), now, Language::Portuguese),
            "04/03"
        );
        assert_eq!(
            format_list_date(at(2024, 3, 4, 8, 0), now, Language::English),
            "3/4/24"
        );
        assert_eq!(
            format_list_date(at(2024, 3, 4, 8, 0), now, Language::Portuguese),
            "04/03/24"
        );
    }

    #[test]
    fn future_dates_fall_back_to_short_dates() {
        let now = at(2026, 10, 31, 12, 0);
        assert_eq!(
            format_list_date(at(2026, 11, 2, 8, 0), now, Language::Portuguese),
            "02/11"
        );
    }

    #[test]
    fn full_date_formats_per_language() {
        let time = at(2026, 10, 31, 14, 7);
        assert_eq!(
            format_full_date(time, Language::English),
            "Oct 31, 2026 at 14:07"
        );
        assert_eq!(
            format_full_date(time, Language::Portuguese),
            "31/10/2026 14:07"
        );
    }

    #[test]
    fn quote_date_follows_gmail_per_language() {
        let time = at(2026, 11, 2, 9, 5);
        assert_eq!(
            format_quote_date(time, Language::English),
            "Mon, Nov 2, 2026 at 9:05 AM"
        );
        assert_eq!(
            format_quote_date(time, Language::Portuguese),
            "seg., 2 de nov. de 2026 às 09:05"
        );
    }

    #[test]
    fn unknown_times_use_the_fallback() {
        assert_eq!(list_date(0, "09:42", Language::English), "09:42");
        assert_eq!(full_date(-5, "Today", Language::English), "Today");
        assert!(local(0).is_none());
    }

    #[test]
    fn known_times_are_formatted() {
        let now = now_unix();
        assert!(now > 1_700_000_000);
        assert_ne!(list_date(now, "fallback", Language::English), "fallback");
        assert!(full_date(now, "fallback", Language::Portuguese).contains('/'));
    }

    #[test]
    fn clock_time_is_hours_and_minutes() {
        assert_eq!(clock_time(0), "");
        assert_eq!(clock_time(now_unix()).len(), 5);
    }

    #[test]
    fn weekday_index_is_clamped() {
        assert_eq!(weekday(9, Language::English), "Sunday");
    }
}
