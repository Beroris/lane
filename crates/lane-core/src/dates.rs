//! Dates as Lane writes them ("YYYY-MM-DD") and the short forms the interface shows.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_LONG: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn parse(date: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

fn write(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// Whether `date` is a real day written "YYYY-MM-DD".
pub fn valid(date: &str) -> bool {
    date.len() == 10 && parse(date).is_some()
}

/// Today where the user is.
pub fn today() -> String {
    write(Local::now().date_naive())
}

/// `date` moved by `days`. Returns it unchanged when it isn't a date.
pub fn add_days(date: &str, days: i64) -> String {
    parse(date).map_or_else(|| date.to_string(), |d| write(d + Duration::days(days)))
}

/// Days from `from` to `to`: negative when `to` is earlier.
pub fn days_between(from: &str, to: &str) -> Option<i64> {
    Some((parse(to)? - parse(from)?).num_days())
}

/// How pressing a due date is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Overdue,
    /// Today or tomorrow.
    Soon,
    Later,
}

/// A due date the way a card shows it: "Today", "Tomorrow", "Dec 30", "Mar 3, 2027".
pub fn due_label(due: &str, today: &str) -> (String, Due) {
    let (Some(d), Some(t)) = (parse(due), parse(today)) else { return (due.to_string(), Due::Later) };
    let away = (d - t).num_days();
    let text = match away {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        -1 => "Yesterday".to_string(),
        _ if d.year() == t.year() => format!("{} {}", MONTHS[d.month0() as usize], d.day()),
        _ => format!("{} {}, {}", MONTHS[d.month0() as usize], d.day(), d.year()),
    };
    (
        text,
        if away < 0 {
            Due::Overdue
        } else if away <= 1 {
            Due::Soon
        } else {
            Due::Later
        },
    )
}

/// A date in full: "30 December 2026".
pub fn long(date: &str) -> String {
    parse(date).map_or_else(|| date.to_string(), |d| format!("{} {} {}", d.day(), MONTHS_LONG[d.month0() as usize], d.year()))
}

fn local(ts: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(ts, 0).single()
}

/// How long ago a moment was: "just now", "5 min ago", "3 h ago", "2 d ago", then the date.
pub fn ago(ts: i64, now: i64) -> String {
    let secs = (now - ts).max(0);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        86_400..=604_799 => format!("{} d ago", secs / 86_400),
        _ => stamp(ts, now),
    }
}

/// A moment as a short date: "Dec 6", with the year when it isn't this one.
pub fn stamp(ts: i64, now: i64) -> String {
    let (Some(d), Some(n)) = (local(ts), local(now)) else { return String::new() };
    if d.year() == n.year() {
        format!("{} {}", MONTHS[d.month0() as usize], d.day())
    } else {
        format!("{} {}, {}", MONTHS[d.month0() as usize], d.day(), d.year())
    }
}

/// A moment as a date and time, for agents: "2026-12-06 18:40".
pub fn date_time(ts: i64) -> String {
    local(ts).map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// This moment for a file's name: "2026-12-06-184005123".
pub(crate) fn file_stamp() -> String {
    Local::now().format("%Y-%m-%d-%H%M%S%3f").to_string()
}

/// A moment as the day and time, in words for the last two days: "Today, 18:40", "Dec 4, 18:40".
pub fn day_and_time(ts: i64) -> String {
    let Some(d) = local(ts) else { return String::new() };
    let (day, _) = due_label(&write(d.date_naive()), &today());
    format!("{day}, {}", d.format("%H:%M"))
}

/// One month laid out for a calendar: its title and six weeks of days starting on Monday, each
/// as `(date, day of the month, in this month)`.
pub fn month_grid(year: i32, month: u32) -> (String, Vec<(String, u32, bool)>) {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else { return (String::new(), Vec::new()) };
    let start = first - Duration::days(first.weekday().num_days_from_monday() as i64);
    let days = (0..42)
        .map(|n| {
            let d = start + Duration::days(n);
            (write(d), d.day(), d.month() == month && d.year() == year)
        })
        .collect();
    (format!("{} {}", MONTHS_LONG[(month - 1) as usize], year), days)
}

/// The year and month of a date, or of today when it isn't one.
pub fn year_month(date: &str) -> (i32, u32) {
    let d = parse(date).unwrap_or_else(|| Local::now().date_naive());
    (d.year(), d.month())
}

/// The month `step` months away from the given one.
pub fn shift_month(year: i32, month: u32, step: i32) -> (i32, u32) {
    let n = year * 12 + month as i32 - 1 + step;
    (n.div_euclid(12), n.rem_euclid(12) as u32 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_states() {
        assert_eq!(due_label("2026-12-06", "2026-12-06"), ("Today".into(), Due::Soon));
        assert_eq!(due_label("2026-12-07", "2026-12-06"), ("Tomorrow".into(), Due::Soon));
        assert_eq!(due_label("2026-11-30", "2026-12-06"), ("Nov 30".into(), Due::Overdue));
        assert_eq!(due_label("2027-03-03", "2026-12-06"), ("Mar 3, 2027".into(), Due::Later));
        assert!(valid("2028-02-29") && !valid("2027-02-29") && !valid("2026-1-5"));
        assert_eq!(add_days("2026-12-31", 1), "2027-01-01");
    }

    #[test]
    fn calendar_month() {
        let (title, days) = month_grid(2026, 12);
        assert_eq!(title, "December 2026");
        // 1 December 2026 is a Tuesday, so the grid starts on Monday 30 November.
        assert_eq!(days[0], ("2026-11-30".to_string(), 30, false));
        assert_eq!(days[1], ("2026-12-01".to_string(), 1, true));
        assert_eq!(days.len(), 42);
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
    }
}
