//! Compatible UTC timestamp parsing and formatting.

use super::{Refusal, Result};
use std::time::{SystemTime, UNIX_EPOCH};

/// Microseconds since the Unix epoch, always UTC.
pub type Instant = i64;

pub fn clock() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn now_micros() -> Instant {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// `datetime.now(timezone.utc).isoformat(timespec="microseconds")`.
pub fn now() -> String {
    format_instant(now_micros())
}

pub fn format_instant(micros: Instant) -> String {
    let seconds = micros.div_euclid(1_000_000);
    let fraction = micros.rem_euclid(1_000_000);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{fraction:06}+00:00",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `timestamp()`: `datetime.fromisoformat` of an aware value, as UTC
/// microseconds. Naive or malformed input is refused.
pub fn timestamp(value: &str) -> Result<Instant> {
    parse_iso(value).ok_or_else(|| Refusal::new("invalid", "Timestamp must include a timezone"))
}

fn digits(value: &[u8], count: usize) -> Option<i64> {
    if value.len() < count || !value[..count].iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        value[..count]
            .iter()
            .fold(0, |sum, b| sum * 10 + i64::from(b - b'0')),
    )
}

fn byte(text: &[u8], index: usize) -> u8 {
    text.get(index).copied().unwrap_or(0)
}

fn digits_at(text: &[u8], at: usize, count: usize) -> Option<i64> {
    digits(text.get(at..).unwrap_or_default(), count)
}

/// CPython's `_find_isoformat_datetime_separator`.
fn date_end(text: &[u8]) -> Option<usize> {
    let length = text.len();
    if length == 7 {
        return Some(7);
    }
    if byte(text, 4) == b'-' {
        if byte(text, 5) != b'W' {
            return Some(10);
        }
        if length > 8 && byte(text, 8) == b'-' {
            if length == 9 {
                return None;
            }
            if length > 10 && byte(text, 10).is_ascii_digit() {
                return Some(8);
            }
            return Some(10);
        }
        return Some(8);
    }
    if byte(text, 4) == b'W' {
        let mut index = 7;
        while index < length && byte(text, index).is_ascii_digit() {
            index += 1;
        }
        if index < 9 {
            return Some(index);
        }
        return Some(if index % 2 == 0 { 7 } else { 8 });
    }
    Some(8)
}

/// CPython's `parse_isoformat_date`; reads may run past `length` like the C
/// pointer walk does over the NUL-terminated buffer.
fn parse_date(text: &[u8], length: usize) -> Option<(i64, i64, i64)> {
    let year = digits_at(text, 0, 4)?;
    let separated = byte(text, 4) == b'-';
    let mut at = 4 + usize::from(separated);
    if byte(text, at) == b'W' {
        at += 1;
        let week = digits_at(text, at, 2)?;
        at += 2;
        let mut weekday = 1;
        if at < length {
            if separated {
                if byte(text, at) != b'-' {
                    return None;
                }
                at += 1;
            }
            weekday = digits_at(text, at, 1)?;
        }
        return iso_week_date(year, week, weekday);
    }
    let month = digits_at(text, at, 2)?;
    at += 2;
    if separated {
        if byte(text, at) != b'-' {
            return None;
        }
        at += 1;
    }
    Some((year, month, digits_at(text, at, 2)?))
}

/// CPython's `iso_to_ymd`.
fn iso_week_date(year: i64, week: i64, weekday: i64) -> Option<(i64, i64, i64)> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    let first = days_from_civil(year, 1, 1);
    // Monday is 0; 1970-01-01 was a Thursday.
    let first_weekday = (first + 3).rem_euclid(7);
    if !(1..53).contains(&week)
        && !(week == 53 && (first_weekday == 3 || (first_weekday == 2 && is_leap(year))))
    {
        return None;
    }
    if !(1..8).contains(&weekday) {
        return None;
    }
    let monday = first - first_weekday + if first_weekday > 3 { 7 } else { 0 };
    Some(civil(monday + (week - 1) * 7 + weekday - 1))
}

/// CPython's `parse_hh_mm_ss_ff` over `text[start..end]`: the return code
/// (1 when a byte other than NUL follows) and hour, minute, second, microsecond.
fn parse_clock(text: &[u8], start: usize, end: usize) -> Option<(bool, [i64; 4])> {
    let mut values = [0i64; 4];
    let mut at = start;
    let mut separated = true;
    let mut index = 0;
    while index < 3 {
        values[index] = digits_at(text, at, 2)?;
        at += 2;
        let c = byte(text, at);
        at += 1;
        if index == 0 {
            separated = c == b':';
        }
        if at >= end {
            return Some((c != 0, values));
        } else if separated && c == b':' {
            if index == 2 {
                return None;
            }
        } else if c == b'.' || c == b',' {
            if index < 2 {
                return None;
            }
            break;
        } else if !separated {
            at -= 1;
        } else {
            return None;
        }
        index += 1;
    }
    let count = (end - at).min(6);
    let fraction = digits_at(text, at, count)?;
    values[3] = fraction * 10_i64.pow((6 - count) as u32);
    at += count;
    while byte(text, at).is_ascii_digit() {
        at += 1;
    }
    Some((byte(text, at) != 0, values))
}

/// `datetime.fromisoformat` exactly as CPython 3.14's C implementation,
/// after the `Z` to `+00:00` rewrite of `timestamp()`: UTC microseconds of an
/// aware value, or `None` for naive and malformed input.
fn parse_iso(value: &str) -> Option<Instant> {
    let value = value.replace('Z', "+00:00");
    if value.chars().count() < 7 {
        return None;
    }
    let text = value.as_bytes();
    let length = text.len();
    let split = date_end(text)?;
    let (mut year, mut month, mut day) = parse_date(text, split)?;
    if length <= split {
        return None;
    }
    // Skip the one separator character, whatever its UTF-8 width.
    let lead = text[split];
    let mut at = split
        + match lead {
            _ if lead & 0x80 == 0 => 1,
            _ if lead & 0xf0 == 0xe0 => 3,
            _ if lead & 0xf0 == 0xf0 => 4,
            _ => 2,
        };
    let mut zone = at;
    loop {
        if matches!(byte(text, zone), b'Z' | b'+' | b'-') {
            break;
        }
        zone += 1;
        if zone >= length {
            break;
        }
    }
    let (more, [mut hour, minute, second, micros]) = parse_clock(text, at, zone)?;
    if zone == length {
        // Naive, or trailing text without a zone.
        let _ = more;
        return None;
    }
    let offset = if byte(text, zone) == b'Z' {
        if byte(text, zone + 1) != 0 {
            return None;
        }
        0
    } else {
        let sign = if byte(text, zone) == b'-' { -1 } else { 1 };
        at = zone + 1;
        let (more, [h, m, s, f]) = parse_clock(text, at, length)?;
        if more {
            return None;
        }
        let seconds = h * 3600 + m * 60 + s;
        if seconds == 0 {
            // A zero-second offset is UTC; its microseconds are discarded.
            0
        } else {
            let total = sign * (seconds * 1_000_000 + f);
            if total.abs() >= 86_400_000_000 {
                return None;
            }
            total
        }
    };
    if hour == 24 && month <= 12 {
        let limit = days_in_month(year, month);
        if day <= limit {
            if minute != 0 || second != 0 || micros != 0 {
                return None;
            }
            hour = 0;
            day += 1;
            if day > limit {
                day = 1;
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
            }
        }
    }
    if !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || day > month_length(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let local = (days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
        * 1_000_000
        + micros;
    Some(local - offset)
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// CPython's `days_in_month`, including its zero for month 0.
fn days_in_month(year: i64, month: i64) -> i64 {
    if month == 0 {
        0
    } else {
        month_length(year, month)
    }
}

fn month_length(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        _ => 28,
    }
}

pub fn instant_now() -> Instant {
    now_micros()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_round_trip() {
        let stamp = "2026-10-28T03:28:20.123456+00:00";
        assert_eq!(format_instant(timestamp(stamp).unwrap()), stamp);
        assert_eq!(
            timestamp("2026-10-28T03:28:20Z").unwrap(),
            timestamp("2026-10-28T11:28:20+08:00").unwrap()
        );
        assert!(timestamp("2026-10-28T03:28:20").is_err());
        assert!(timestamp("2026-02-30T00:00:00+00:00").is_err());
    }
}
