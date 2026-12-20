//! Calendar date math, Thai formatting, recurrence expansion, and form helpers.
//!
//! Ported from `desktop/src/lib/calendar.ts`.

use std::collections::{BTreeMap, HashSet};

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use laab_core::actions::{CalendarEvent, CalendarEventInput, CalendarRecurrence, RepeatInput};

pub const ALL_CALENDARS: &str = "all";

pub const THAI_MONTHS: [&str; 12] = [
    "มกราคม",
    "กุมภาพันธ์",
    "มีนาคม",
    "เมษายน",
    "พฤษภาคม",
    "มิถุนายน",
    "กรกฎาคม",
    "สิงหาคม",
    "กันยายน",
    "ตุลาคม",
    "พฤศจิกายน",
    "ธันวาคม",
];

pub const SHORT_MONTHS: [&str; 12] = [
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

pub const WEEKDAY_LETTERS: [&str; 7] = ["อา", "จ", "อ", "พ", "พฤ", "ศ", "ส"];
pub const WEEKDAY_SHORT: [&str; 7] = ["อา.", "จ.", "อ.", "พ.", "พฤ.", "ศ.", "ส."];
pub const WEEKDAY_LONG: [&str; 7] = [
    "อาทิตย์",
    "จันทร์",
    "อังคาร",
    "พุธ",
    "พฤหัสบดี",
    "ศุกร์",
    "เสาร์",
];
pub const DOW_CODES: [&str; 7] = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"];

pub const REMINDER_OPTIONS: [(i32, &str); 6] = [
    (1, "1 ชั่วโมงก่อน"),
    (3, "2 ชั่วโมงก่อน"),
    (4, "1 วันก่อน"),
    (5, "2 วันก่อน"),
    (2, "12.00 น. วันก่อนหน้า"),
    (6, "12.00 น. 2 วันก่อน"),
];

pub fn reminder_label(value: i32) -> String {
    REMINDER_OPTIONS
        .iter()
        .find(|(v, _)| *v == value)
        .map(|(_, label)| (*label).to_string())
        .unwrap_or_else(|| format!("แจ้งเตือน ({value})"))
}

pub fn calendar_name(chat_id: &str, chat_name: Option<&str>, line_name: Option<&str>) -> String {
    if let Some(name) = chat_name.filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    if let Some(name) = line_name.filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    if chat_id.starts_with("cal:") {
        "ปฏิทินของฉัน".to_string()
    } else {
        "แชท".to_string()
    }
}

/// Formats `year`, 1-based `month`, `day` as `"YYYY-MM-DD"`.
pub fn day_key(year: i32, month: u32, day: u32) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn parse_day_key(key: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(key.trim(), "%Y-%m-%d").ok()
}

pub fn today_key() -> String {
    let d = Local::now().date_naive();
    day_key(d.year(), d.month(), d.day())
}

pub fn local_ms_to_naive(ms: i64) -> NaiveDateTime {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.naive_local())
        .unwrap_or_else(|| {
            chrono::DateTime::from_timestamp_millis(ms)
                .map(|dt| dt.naive_utc())
                .unwrap_or_default()
        })
}

pub fn naive_to_local_ms(dt: NaiveDateTime) -> i64 {
    Local
        .from_local_datetime(&dt)
        .earliest()
        .or_else(|| Local.from_local_datetime(&dt).latest())
        .map(|d| d.timestamp_millis())
        .unwrap_or_else(|| dt.and_utc().timestamp_millis())
}

/// Converts a `"YYYY-MM-DD"` key and optional `"HH:MM"` time into local epoch ms.
#[allow(dead_code)]
pub fn local_datetime_ms(date: &str, time: &str) -> Option<i64> {
    let d = parse_day_key(date)?;
    let t = NaiveTime::parse_from_str(time.trim(), "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(time.trim(), "%H:%M:%S"))
        .unwrap_or(NaiveTime::MIN);
    Some(naive_to_local_ms(d.and_time(t)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridCell {
    pub key: String,
    pub day: u32,
    pub in_month: bool,
}

/// Six weeks from the Sunday on or before the 1st of `(year, month)` (`month` is 1..=12).
pub fn month_grid(year: i32, month: u32) -> Vec<GridCell> {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid year/month");
    let offset = first.weekday().num_days_from_sunday() as i64;
    let start = first - chrono::Duration::days(offset);
    (0..42)
        .map(|i| {
            let d = start + chrono::Duration::days(i);
            GridCell {
                key: day_key(d.year(), d.month(), d.day()),
                day: d.day(),
                in_month: d.month() == month && d.year() == year,
            }
        })
        .collect()
}

/// Epoch ms range covering a month grid with a couple days of margin.
pub fn grid_range(year: i32, month: u32) -> (i64, i64) {
    let cells = month_grid(year, month);
    let first = parse_day_key(&cells[0].key).unwrap();
    let last = parse_day_key(&cells[cells.len() - 1].key).unwrap();
    let from = naive_to_local_ms((first - chrono::Duration::days(2)).and_hms_opt(0, 0, 0).unwrap());
    let to = naive_to_local_ms((last + chrono::Duration::days(3)).and_hms_opt(0, 0, 0).unwrap());
    (from, to)
}

/// Steps `(year, month)` by `delta` months (`month` is 1..=12).
pub fn step_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta;
    let y = total.div_euclid(12);
    let m = (total.rem_euclid(12) + 1) as u32;
    (y, m)
}

/// The days an event covers, in order (at most 366).
pub fn event_days(e: &CalendarEvent) -> Vec<String> {
    let first = local_ms_to_naive(e.start).date();
    let last_ms = e.start.max(e.end.saturating_sub(1));
    let last = local_ms_to_naive(last_ms).date();
    let mut out = Vec::new();
    let mut cur = first;
    while cur <= last && out.len() < 366 {
        out.push(day_key(cur.year(), cur.month(), cur.day()));
        cur += chrono::Duration::days(1);
    }
    out
}

/// Groups events by the `"YYYY-MM-DD"` day keys they cover.
pub fn group_by_day(events: &[CalendarEvent]) -> BTreeMap<String, Vec<CalendarEvent>> {
    let mut map: BTreeMap<String, Vec<CalendarEvent>> = BTreeMap::new();
    for e in events {
        for key in event_days(e) {
            map.entry(key).or_default().push(e.clone());
        }
    }
    map
}

fn clock_of(dt: NaiveDateTime) -> String {
    format!("{}.{:02}", dt.hour(), dt.minute())
}

/// `"พ. 4 พ.ย."` for a day key; includes the year when it isn't `this_year`.
pub fn day_label(key: &str, this_year: i32) -> String {
    let Some(d) = parse_day_key(key) else {
        return key.to_string();
    };
    let wd = d.weekday().num_days_from_sunday() as usize;
    let m = (d.month() - 1) as usize;
    if d.year() == this_year {
        format!("{} {} {}", WEEKDAY_SHORT[wd], d.day(), SHORT_MONTHS[m])
    } else {
        format!(
            "{} {} {} {}",
            WEEKDAY_SHORT[wd],
            d.day(),
            SHORT_MONTHS[m],
            d.year()
        )
    }
}

/// `"วันพุธที่ 4 พฤศจิกายน"`, with the year when it isn't `this_year`.
pub fn long_day_label(key: &str, this_year: i32) -> String {
    let Some(d) = parse_day_key(key) else {
        return key.to_string();
    };
    let wd = d.weekday().num_days_from_sunday() as usize;
    let m = (d.month() - 1) as usize;
    if d.year() == this_year {
        format!("วัน{}ที่ {} {}", WEEKDAY_LONG[wd], d.day(), THAI_MONTHS[m])
    } else {
        format!(
            "วัน{}ที่ {} {} {}",
            WEEKDAY_LONG[wd],
            d.day(),
            THAI_MONTHS[m],
            d.year()
        )
    }
}

/// Agenda time column for `e` on `day`: `(from, to)`.
pub fn agenda_times(e: &CalendarEvent, day: &str) -> (String, String) {
    if e.all_day {
        return ("ทั้งวัน".to_string(), String::new());
    }
    let days = event_days(e);
    let is_first = days.first().map(|s| s.as_str()) == Some(day);
    let is_last = days.last().map(|s| s.as_str()) == Some(day);
    if !is_first && !is_last {
        return ("ทั้งวัน".to_string(), String::new());
    }
    let a = clock_of(local_ms_to_naive(e.start));
    let b = clock_of(local_ms_to_naive(e.end));
    if is_first && is_last {
        (a, if e.end > e.start { b } else { String::new() })
    } else if is_first {
        (a, "→".to_string())
    } else {
        ("→".to_string(), b)
    }
}

/// Time line shown under an event's title.
pub fn time_label(e: &CalendarEvent, this_year: i32) -> String {
    let days = event_days(e);
    if e.all_day {
        return if days.len() <= 1 {
            "ทั้งวัน".to_string()
        } else {
            format!(
                "{} – {}",
                day_label(&days[0], this_year),
                day_label(days.last().unwrap(), this_year)
            )
        };
    }
    let a = local_ms_to_naive(e.start);
    let b = local_ms_to_naive(e.end);
    if days.len() <= 1 {
        if e.end > e.start {
            format!("{} – {} น.", clock_of(a), clock_of(b))
        } else {
            format!("{} น.", clock_of(a))
        }
    } else {
        format!(
            "{} {} – {} {} น.",
            day_label(&day_key(a.year(), a.month(), a.day()), this_year),
            clock_of(a),
            day_label(&day_key(b.year(), b.month(), b.day()), this_year),
            clock_of(b)
        )
    }
}

/// Parses flexible user time input into `"HH:MM"`:
/// `"9"`, `"930"`, `"0930"`, `"9.30"`, `"9:30"`, `"21.15 น."`, `"9.30pm"`, `"บ่าย 2"`.
pub fn parse_time(text: &str) -> Option<String> {
    let mut s = text
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
    if let Some(stripped) = s.strip_suffix("น.") {
        s = stripped.to_string();
    } else if let Some(stripped) = s.strip_suffix('น') {
        s = stripped.to_string();
    }

    let mut afternoon = false;
    let mut morning = false;
    if let Some(rest) = s.strip_prefix("บ่ายโมง") {
        afternoon = true;
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix("บ่าย") {
        afternoon = true;
        s = rest.to_string();
    }

    for suffix in ["am", "pm", "a", "p"] {
        if let Some(rest) = s.strip_suffix(suffix) {
            if suffix.starts_with('p') {
                afternoon = true;
            } else {
                morning = true;
            }
            s = rest.to_string();
            break;
        }
    }

    let (mut h, m): (u32, u32) = if let Some(idx) = s.find(['.', ':', ';', ',']) {
        let hs = &s[..idx];
        let ms = &s[idx + 1..];
        let h = hs.parse::<u32>().ok()?;
        let m = if ms.len() == 1 {
            format!("{ms}0").parse::<u32>().ok()?
        } else if ms.len() == 2 {
            ms.parse::<u32>().ok()?
        } else {
            return None;
        };
        (h, m)
    } else if !s.is_empty() && s.len() <= 4 && s.chars().all(|c| c.is_ascii_digit()) {
        if s.len() <= 2 {
            (s.parse::<u32>().ok()?, 0)
        } else {
            let split = s.len() - 2;
            (s[..split].parse::<u32>().ok()?, s[split..].parse::<u32>().ok()?)
        }
    } else {
        return None;
    };

    if afternoon && h < 12 {
        h += 12;
    }
    if morning && h == 12 {
        h = 0;
    }
    if h > 23 || m > 59 {
        return None;
    }
    Some(format!("{h:02}:{m:02}"))
}

// -- Recurrence expansion ----------------------------------------------------

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next = NaiveDate::from_ymd_opt(ny, nm, 1).unwrap();
    (next - chrono::Duration::days(1)).day()
}

fn parse_by_day(s: &str) -> Option<(u32, i32)> {
    let trimmed = s.trim().to_ascii_uppercase();
    if !trimmed.is_ascii() || trimmed.len() < 2 {
        return None;
    }
    let code = &trimmed[trimmed.len() - 2..];
    let dow = DOW_CODES.iter().position(|c| *c == code)? as u32;
    let prefix = &trimmed[..trimmed.len() - 2];
    let nth = if prefix.is_empty() {
        0
    } else {
        prefix.parse::<i32>().ok()?
    };
    Some((dow, nth))
}

fn nth_weekday(year: i32, month: u32, dow: u32, nth: i32) -> Option<u32> {
    let len = days_in_month(year, month) as i32;
    if nth > 0 {
        let first_wd = NaiveDate::from_ymd_opt(year, month, 1)?
            .weekday()
            .num_days_from_sunday() as i32;
        let d = 1 + ((dow as i32 - first_wd + 7) % 7) + (nth - 1) * 7;
        (d <= len).then_some(d as u32)
    } else {
        let last_wd = NaiveDate::from_ymd_opt(year, month, len as u32)?
            .weekday()
            .num_days_from_sunday() as i32;
        let d = len - ((last_wd - dow as i32 + 7) % 7) + (nth + 1) * 7;
        (d >= 1).then_some(d as u32)
    }
}

fn period_dates(r: &CalendarRecurrence, first: NaiveDate, k: i64) -> Vec<NaiveDate> {
    let parsed_days: Vec<(u32, i32)> = r.by_day.iter().filter_map(|s| parse_by_day(s)).collect();
    match r.frequency {
        "daily" => vec![first + chrono::Duration::days(k)],
        "weekly" => {
            let days_from_mon = first.weekday().num_days_from_monday() as i64;
            let monday = first - chrono::Duration::days(days_from_mon) + chrono::Duration::days(k * 7);
            let dows: Vec<u32> = if parsed_days.is_empty() {
                vec![first.weekday().num_days_from_sunday()]
            } else {
                parsed_days.iter().map(|(d, _)| *d).collect()
            };
            let mut out: Vec<NaiveDate> = dows
                .into_iter()
                .map(|dow| monday + chrono::Duration::days(((dow + 6) % 7) as i64))
                .collect();
            out.sort();
            out.dedup();
            out
        }
        "monthly" => {
            let ym = first.year() * 12 + (first.month() as i32 - 1) + k as i32;
            let y = ym.div_euclid(12);
            let m = (ym.rem_euclid(12) + 1) as u32;
            if parsed_days.is_empty() {
                return NaiveDate::from_ymd_opt(y, m, first.day()).into_iter().collect();
            }
            let mut out = Vec::new();
            for (dow, nth) in parsed_days {
                if nth != 0 {
                    if let Some(d) = nth_weekday(y, m, dow, nth)
                        && let Some(date) = NaiveDate::from_ymd_opt(y, m, d)
                    {
                        out.push(date);
                    }
                } else {
                    for n in 1..=5 {
                        if let Some(d) = nth_weekday(y, m, dow, n)
                            && let Some(date) = NaiveDate::from_ymd_opt(y, m, d)
                        {
                            out.push(date);
                        }
                    }
                }
            }
            out.sort();
            out.dedup();
            out
        }
        "yearly" => NaiveDate::from_ymd_opt(first.year() + k as i32, first.month(), first.day())
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// Unique key for an event or one occurrence of it (`start` differentiates occurrences).
pub fn occurrence_key(e: &CalendarEvent) -> String {
    format!("{}:{}", e.id, e.start)
}

/// Expands recurring events into occurrences overlapping `[from, to)`.
pub fn expand(events: &[CalendarEvent], from: i64, to: i64) -> Vec<CalendarEvent> {
    let mut out = Vec::new();
    for e in events {
        let Some(r) = &e.recurrence else {
            out.push(e.clone());
            continue;
        };
        let per_days: i64 = match r.frequency {
            "daily" => 1,
            "weekly" => 7,
            "monthly" => 31,
            "yearly" => 366,
            _ => {
                out.push(e.clone());
                continue;
            }
        };
        let first_dt = local_ms_to_naive(e.start);
        let first_date = first_dt.date();
        let first_time = first_dt.time();
        let length = (e.end - e.start).max(0);
        let step = r.interval.max(1) as i64;
        let except: HashSet<i64> = r.except_ids.iter().copied().collect();

        let behind = ((from - length - e.start) / 86_400_000 / per_days / step) - 1;
        let mut k = behind.max(0) * step;
        let mut generated = 0usize;
        let mut used_overrides: HashSet<i64> = HashSet::new();

        for guard in 0..2000 {
            if generated >= 500 {
                break;
            }
            let dates = period_dates(r, first_date, k);
            let mut past = false;
            for d in &dates {
                if *d < first_date {
                    continue;
                }
                let start_ms = naive_to_local_ms(d.and_time(first_time));
                if start_ms >= to || r.until.is_some_and(|u| start_ms > u) {
                    past = true;
                    break;
                }
                if start_ms + length.max(1) > from {
                    if let Some(ov) = e.overrides.iter().find(|o| o.recur_id == start_ms) {
                        used_overrides.insert(ov.recur_id);
                        if !ov.deleted {
                            let mut item = e.clone();
                            item.title = ov.title.clone();
                            item.start = ov.start;
                            item.end = ov.end;
                            item.all_day = ov.all_day;
                            if !ov.timezone.is_empty() {
                                item.timezone = ov.timezone.clone();
                            }
                            item.location = ov.location.clone();
                            item.url = ov.url.clone();
                            item.description = ov.description.clone();
                            if !ov.invitees.is_empty() {
                                item.invitees = ov.invitees.clone();
                            }
                            out.push(item);
                            generated += 1;
                        }
                    } else if !except.contains(&start_ms) {
                        let mut item = e.clone();
                        item.start = start_ms;
                        item.end = start_ms + length;
                        out.push(item);
                        generated += 1;
                    }
                }
            }
            if past || (dates.is_empty() && guard > 400) {
                break;
            }
            k += step;
        }

        for ov in &e.overrides {
            if !used_overrides.contains(&ov.recur_id)
                && !ov.deleted
                && ov.start < to
                && ov.end.max(ov.start + 1) > from
            {
                let mut item = e.clone();
                item.title = ov.title.clone();
                item.start = ov.start;
                item.end = ov.end;
                item.all_day = ov.all_day;
                if !ov.timezone.is_empty() {
                    item.timezone = ov.timezone.clone();
                }
                item.location = ov.location.clone();
                item.url = ov.url.clone();
                item.description = ov.description.clone();
                if !ov.invitees.is_empty() {
                    item.invitees = ov.invitees.clone();
                }
                out.push(item);
            }
        }
    }
    out
}

pub fn recurrence_label(e: &CalendarEvent, this_year: i32) -> String {
    let Some(r) = &e.recurrence else {
        return String::new();
    };
    let unit = match r.frequency {
        "daily" => "วัน",
        "weekly" => "สัปดาห์",
        "monthly" => "เดือน",
        "yearly" => "ปี",
        _ => return String::new(),
    };
    let n = r.interval.max(1);
    let mut text = if n == 1 {
        format!("ทุก{unit}")
    } else {
        format!("ทุก {n} {unit}")
    };
    let parsed_days: Vec<(u32, i32)> = r.by_day.iter().filter_map(|s| parse_by_day(s)).collect();
    let first = local_ms_to_naive(e.start).date();
    match r.frequency {
        "weekly" if !parsed_days.is_empty() => {
            let names: Vec<&str> = parsed_days
                .iter()
                .map(|(dow, _)| WEEKDAY_LONG[*dow as usize])
                .collect();
            text.push_str(&format!(" วัน{}", names.join(" ")));
        }
        "monthly" => {
            if parsed_days.is_empty() {
                text.push_str(&format!(" วันที่ {}", first.day()));
            } else {
                let parts: Vec<String> = parsed_days
                    .iter()
                    .map(|(dow, nth)| {
                        let ord = match *nth {
                            0 => String::new(),
                            1 => "แรก".to_string(),
                            -1 => "สุดท้าย".to_string(),
                            other => format!("ที่ {other}"),
                        };
                        format!("วัน{}{}", WEEKDAY_LONG[*dow as usize], ord)
                    })
                    .collect();
                text.push_str(&format!(" {}", parts.join(" ")));
            }
        }
        "yearly" => {
            text.push_str(&format!(
                " วันที่ {} {}",
                first.day(),
                THAI_MONTHS[(first.month() - 1) as usize]
            ));
        }
        _ => {}
    }
    if let Some(until) = r.until {
        let ud = local_ms_to_naive(until).date();
        text.push_str(&format!(
            " จนถึง {}",
            day_label(&day_key(ud.year(), ud.month(), ud.day()), this_year)
        ));
    }
    text
}

// -- Editor form model -------------------------------------------------------

#[derive(Debug, Clone)]
pub struct EventFormState {
    pub title: String,
    pub all_day: bool,
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
    pub location: String,
    pub url: String,
    pub description: String,
    pub reminders: Vec<i32>,
    pub repeat_freq: String,
    pub repeat_interval: u32,
    pub repeat_weekdays: Vec<String>,
    pub notify: bool,
}

impl EventFormState {
    pub fn new_for_day(day: &str) -> Self {
        let now = Local::now();
        let today = today_key();
        let h = if day == today {
            (now.hour() + 1).min(23)
        } else {
            9
        };
        let end_time = if h == 23 {
            "23:59".to_string()
        } else {
            format!("{:02}:00", h + 1)
        };
        let wd = parse_day_key(day)
            .map(|d| DOW_CODES[d.weekday().num_days_from_sunday() as usize])
            .unwrap_or("MO");
        Self {
            title: String::new(),
            all_day: false,
            start_date: day.to_string(),
            start_time: format!("{h:02}:00"),
            end_date: day.to_string(),
            end_time,
            location: String::new(),
            url: String::new(),
            description: String::new(),
            reminders: Vec::new(),
            repeat_freq: "none".to_string(),
            repeat_interval: 1,
            repeat_weekdays: vec![wd.to_string()],
            notify: true,
        }
    }

    pub fn from_event(e: &CalendarEvent) -> Self {
        let a = local_ms_to_naive(e.start);
        let b = local_ms_to_naive(if e.all_day {
            e.start.max(e.end.saturating_sub(1))
        } else {
            e.end
        });
        let (repeat_freq, repeat_interval, repeat_weekdays) = if let Some(r) = &e.recurrence {
            let freq = match r.frequency {
                "daily" | "weekly" | "monthly" | "yearly" => r.frequency.to_string(),
                _ => "none".to_string(),
            };
            let wds = if freq == "weekly" && !r.by_day.is_empty() {
                r.by_day.clone()
            } else {
                vec![DOW_CODES[a.date().weekday().num_days_from_sunday() as usize].to_string()]
            };
            (freq, r.interval.max(1), wds)
        } else {
            (
                "none".to_string(),
                1,
                vec![DOW_CODES[a.date().weekday().num_days_from_sunday() as usize].to_string()],
            )
        };
        Self {
            title: e.title.clone(),
            all_day: e.all_day,
            start_date: day_key(a.year(), a.month(), a.day()),
            start_time: format!("{:02}:{:02}", a.hour(), a.minute()),
            end_date: day_key(b.year(), b.month(), b.day()),
            end_time: format!("{:02}:{:02}", b.hour(), b.minute()),
            location: e.location.clone(),
            url: e.url.clone(),
            description: e.description.clone(),
            reminders: e.reminders.clone(),
            repeat_freq,
            repeat_interval,
            repeat_weekdays,
            notify: false,
        }
    }

    pub fn to_input(&self, timezone: &str) -> Result<CalendarEventInput, String> {
        if self.title.trim().is_empty() {
            return Err("ใส่ชื่อนัดหมายก่อน".to_string());
        }
        let start_date = parse_day_key(&self.start_date)
            .ok_or_else(|| "รูปแบบวันเริ่มไม่ถูกต้อง (YYYY-MM-DD)".to_string())?;
        let end_date = parse_day_key(&self.end_date)
            .ok_or_else(|| "รูปแบบวันสิ้นสุดไม่ถูกต้อง (YYYY-MM-DD)".to_string())?;

        let (start, end) = if self.all_day {
            let s = naive_to_local_ms(start_date.and_hms_opt(0, 0, 0).unwrap());
            let next = end_date + chrono::Duration::days(1);
            let e = naive_to_local_ms(next.and_hms_opt(0, 0, 0).unwrap());
            (s, e)
        } else {
            let st_str = parse_time(&self.start_time)
                .ok_or_else(|| "เวลาเริ่มไม่ถูกต้อง (เช่น 09:00 หรือ 14:30)".to_string())?;
            let et_str = parse_time(&self.end_time)
                .ok_or_else(|| "เวลาสิ้นสุดไม่ถูกต้อง (เช่น 10:00 หรือ 15:30)".to_string())?;
            let st = NaiveTime::parse_from_str(&st_str, "%H:%M").unwrap();
            let et = NaiveTime::parse_from_str(&et_str, "%H:%M").unwrap();
            (
                naive_to_local_ms(start_date.and_time(st)),
                naive_to_local_ms(end_date.and_time(et)),
            )
        };

        if end < start {
            return Err("เวลาสิ้นสุดต้องไม่ก่อนเวลาเริ่ม".to_string());
        }

        let repeat = if self.repeat_freq == "none" {
            None
        } else {
            let by_day = if self.repeat_freq == "weekly" {
                self.repeat_weekdays.clone()
            } else {
                Vec::new()
            };
            Some(RepeatInput {
                frequency: self.repeat_freq.clone(),
                interval: self.repeat_interval.max(1),
                until: None,
                by_day,
            })
        };

        Ok(CalendarEventInput {
            title: self.title.trim().to_string(),
            start,
            end,
            all_day: self.all_day,
            timezone: if timezone.is_empty() {
                "Asia/Bangkok".to_string()
            } else {
                timezone.to_string()
            },
            location: self.location.trim().to_string(),
            url: self.url.trim().to_string(),
            description: self.description.trim_end().to_string(),
            reminders: Some(self.reminders.clone()),
            repeat,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_grid_starts_on_sunday_and_has_42_cells() {
        let cells = month_grid(2026, 12);
        assert_eq!(cells.len(), 42);
        assert_eq!(cells[0].key, "2026-11-29");
        assert!(!cells[0].in_month);
        assert_eq!(cells[2].key, "2026-12-01");
        assert!(cells[2].in_month);
    }

    #[test]
    fn step_month_wraps_years() {
        assert_eq!(step_month(2026, 1, -1), (2025, 12));
        assert_eq!(step_month(2026, 12, 1), (2027, 1));
    }

    #[test]
    fn parse_time_handles_thai_and_english_formats() {
        assert_eq!(parse_time("9"), Some("09:00".into()));
        assert_eq!(parse_time("930"), Some("09:30".into()));
        assert_eq!(parse_time("09:45"), Some("09:45".into()));
        assert_eq!(parse_time("21.15 น."), Some("21:15".into()));
        assert_eq!(parse_time("9.30pm"), Some("21:30".into()));
        assert_eq!(parse_time("บ่าย 2"), Some("14:00".into()));
        assert_eq!(parse_time("25:00"), None);
    }

    #[test]
    fn day_labels_format_thai_dates() {
        assert_eq!(day_label("2026-11-04", 2026), "พ. 4 พ.ย.");
        assert_eq!(day_label("2027-11-04", 2026), "พฤ. 4 พ.ย. 2027");
        assert_eq!(
            long_day_label("2026-11-04", 2026),
            "วันพุธที่ 4 พฤศจิกายน"
        );
    }

    #[test]
    fn expand_weekly_recurrence_generates_occurrences() {
        let start = local_datetime_ms("2026-12-01", "09:00").unwrap();
        let end = local_datetime_ms("2026-12-01", "10:00").unwrap();
        let event = CalendarEvent {
            id: "r1".into(),
            title: "Standup".into(),
            start,
            end,
            recurrence: Some(CalendarRecurrence {
                frequency: "weekly",
                interval: 1,
                until: None,
                by_day: vec!["TU".into()],
                except_ids: Vec::new(),
            }),
            ..Default::default()
        };
        let (from, to) = grid_range(2026, 12);
        let expanded = expand(&[event], from, to);
        assert!(expanded.len() >= 5);
    }

    #[test]
    fn event_form_validates_title_and_order() {
        let mut f = EventFormState::new_for_day("2026-12-20");
        assert!(f.to_input("Asia/Bangkok").is_err());

        f.title = "ประชุมทีม".into();
        f.start_time = "14:00".into();
        f.end_time = "13:00".into();
        assert!(f.to_input("Asia/Bangkok").is_err());

        f.end_time = "15:30".into();
        let input = f.to_input("Asia/Bangkok").unwrap();
        assert_eq!(input.title, "ประชุมทีม");
        assert!(input.end > input.start);
    }

    #[test]
    fn parse_by_day_rejects_non_ascii_without_panic() {
        assert_eq!(parse_by_day("TU"), Some((2, 0)));
        assert_eq!(parse_by_day("-1FR"), Some((5, -1)));
        assert_eq!(parse_by_day("ก"), None);
        assert_eq!(parse_by_day("1ก"), None);
        assert_eq!(parse_by_day("จ."), None);
    }
}
