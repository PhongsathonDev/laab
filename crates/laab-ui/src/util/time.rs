//! Thai date and time labels matching LINE's style (`desktop/src/lib/time.ts`).

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};

const WEEKDAYS: [&str; 7] = [
    "อาทิตย์",
    "จันทร์",
    "อังคาร",
    "พุธ",
    "พฤหัสบดี",
    "ศุกร์",
    "เสาร์",
];

const MONTHS: [&str; 12] = [
    "ม.ค.",
    "ก.พ.",
    "มี.ค.",
    "เม.ย.",
    "พ.ค.",
    "มิ.ย.",
    "ก.ค.",
    "ส.ค.",
    "ก.ย.",
    "ต.ค.",
    "พ.ย.",
    "ธ.ค.",
];

/// Normalizes a LINE timestamp to local [`DateTime`].
/// Values arrive in milliseconds; older rows may be in seconds.
pub fn to_datetime(value: f64) -> Option<DateTime<Local>> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let ms = if value > 1e11 { value } else { value * 1000.0 };
    Local.timestamp_millis_opt(ms as i64).single()
}

fn day_diff(date: DateTime<Local>, now: DateTime<Local>) -> i64 {
    (now.date_naive() - date.date_naive()).num_days()
}

/// Formats clock time in Thai LINE style, e.g. `"13.08 น."`.
#[allow(dead_code)]
pub fn clock(value: f64) -> String {
    let Some(d) = to_datetime(value) else {
        return String::new();
    };
    format_clock(d)
}

fn format_clock(d: DateTime<Local>) -> String {
    format!("{:02}.{:02} น.", d.hour(), d.minute())
}

/// Formats a chat-list timestamp relative to the current local time.
pub fn list_label(value: f64) -> String {
    list_label_at(value, Local::now())
}

/// Formats a chat-list timestamp relative to `now` (deterministic for tests).
pub fn list_label_at(value: f64, now: DateTime<Local>) -> String {
    let Some(d) = to_datetime(value) else {
        return String::new();
    };
    let days = day_diff(d, now);
    if days == 0 {
        let elapsed_secs = now.timestamp() - d.timestamp();
        if (0..60).contains(&elapsed_secs) {
            return "เมื่อกี้".into();
        }
        return format_clock(d);
    }
    if days == 1 {
        return "เมื่อวาน".into();
    }
    if (2..7).contains(&days) {
        let idx = d.weekday().num_days_from_sunday() as usize;
        return WEEKDAYS[idx].into();
    }
    let dm = format!("{} {}", d.day(), MONTHS[d.month0() as usize]);
    if d.year() == now.year() {
        dm
    } else {
        format!("{dm} {}", d.year())
    }
}

/// Formats a timeline day divider header relative to today.
pub fn day_header(value: f64) -> String {
    day_header_at(value, Local::now())
}

/// Formats a timeline day divider header relative to `now`.
pub fn day_header_at(value: f64, now: DateTime<Local>) -> String {
    let Some(d) = to_datetime(value) else {
        return String::new();
    };
    let days = day_diff(d, now);
    if days == 0 {
        return "วันนี้".into();
    }
    if days == 1 {
        return "เมื่อวาน".into();
    }
    let dm = format!("{} {}", d.day(), MONTHS[d.month0() as usize]);
    if d.year() == now.year() {
        dm
    } else {
        format!("{dm} {}", d.year())
    }
}

/// Returns `true` when both timestamps fall on the same local calendar day.
#[allow(dead_code)]
pub fn same_day(a: f64, b: f64) -> bool {
    match (to_datetime(a), to_datetime(b)) {
        (Some(x), Some(y)) => x.date_naive() == y.date_naive(),
        _ => false,
    }
}

/// Full viewer stamp, e.g. `"29 ต.ค. 2026 7.40 น."`.
#[allow(dead_code)]
pub fn full_stamp(value: f64) -> String {
    let Some(d) = to_datetime(value) else {
        return String::new();
    };
    format!(
        "{} {} {} {}.{:02} น.",
        d.day(),
        MONTHS[d.month0() as usize],
        d.year(),
        d.hour(),
        d.minute()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn local_from_ymd_hms(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> DateTime<Local> {
        let offset = FixedOffset::east_opt(7 * 3600).unwrap();
        offset
            .with_ymd_and_hms(y, m, d, h, min, s)
            .single()
            .unwrap()
            .with_timezone(&Local)
    }

    #[test]
    fn handles_zero_and_invalid_values() {
        assert_eq!(list_label(0.0), "");
        assert_eq!(list_label(-10.0), "");
        assert_eq!(list_label(f64::NAN), "");
        assert_eq!(clock(0.0), "");
    }

    #[test]
    fn normalizes_seconds_and_milliseconds() {
        let sec = 1_760_000_000.0;
        let ms = sec * 1000.0;
        assert_eq!(to_datetime(sec).unwrap().timestamp(), to_datetime(ms).unwrap().timestamp());
    }

    #[test]
    fn formats_just_now_today_yesterday_weekday_and_date() {
        let now = local_from_ymd_hms(2026, 10, 29, 14, 30, 0);

        let just_now = (now.timestamp() - 20) as f64 * 1000.0;
        assert_eq!(list_label_at(just_now, now), "เมื่อกี้");

        let earlier = local_from_ymd_hms(2026, 10, 29, 9, 5, 0);
        let expected_clock = format!("{:02}.{:02} น.", earlier.hour(), earlier.minute());
        assert_eq!(list_label_at(earlier.timestamp_millis() as f64, now), expected_clock);

        let yesterday = local_from_ymd_hms(2026, 10, 28, 20, 0, 0);
        assert_eq!(list_label_at(yesterday.timestamp_millis() as f64, now), "เมื่อวาน");

        let three_days = local_from_ymd_hms(2026, 10, 26, 10, 0, 0);
        let wd = WEEKDAYS[three_days.weekday().num_days_from_sunday() as usize];
        assert_eq!(list_label_at(three_days.timestamp_millis() as f64, now), wd);

        let older_same_year = local_from_ymd_hms(2026, 9, 21, 10, 0, 0);
        assert_eq!(
            list_label_at(older_same_year.timestamp_millis() as f64, now),
            format!("{} {}", older_same_year.day(), MONTHS[older_same_year.month0() as usize])
        );

        let prev_year = local_from_ymd_hms(2025, 9, 21, 10, 0, 0);
        assert_eq!(
            list_label_at(prev_year.timestamp_millis() as f64, now),
            format!(
                "{} {} {}",
                prev_year.day(),
                MONTHS[prev_year.month0() as usize],
                prev_year.year()
            )
        );
    }

    #[test]
    fn day_header_and_same_day_work() {
        let now = local_from_ymd_hms(2026, 10, 29, 14, 30, 0);
        assert_eq!(day_header_at(now.timestamp_millis() as f64, now), "วันนี้");
        let y = local_from_ymd_hms(2026, 10, 28, 12, 0, 0);
        assert_eq!(day_header_at(y.timestamp_millis() as f64, now), "เมื่อวาน");
        assert!(!same_day(now.timestamp_millis() as f64, y.timestamp_millis() as f64));
        assert!(same_day(now.timestamp_millis() as f64, now.timestamp_millis() as f64));
    }
}
