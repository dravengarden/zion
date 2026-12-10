//! Validation and identity shared by every Zion interface.

use crate::text;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fmt;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// A refused operation: a stable code, a human message and an HTTP status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl Refusal {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self::with_status(code, message, 400)
    }

    pub fn with_status(code: &str, message: impl Into<String>, status: u16) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            status,
        }
    }

    pub fn body(&self) -> Value {
        json!({"error": self.code, "message": self.message})
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

impl From<std::io::Error> for Refusal {
    fn from(_: std::io::Error) -> Self {
        Refusal::with_status("unavailable", "Memory operation unavailable", 503)
    }
}

pub type Result<T> = std::result::Result<T, Refusal>;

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

/// `text()`: a nonempty, bounded string without NUL.
pub fn text<'a>(value: Option<&'a Value>, name: &str, maximum: usize) -> Result<&'a str> {
    match value {
        Some(Value::String(value)) if text::has_content(value) && value.len() <= maximum => {
            if value.contains('\0') {
                Err(Refusal::new("invalid", format!("{name} contains a NUL")))
            } else {
                Ok(value)
            }
        }
        _ => Err(Refusal::new(
            "invalid",
            format!("{name} must be a nonempty bounded string"),
        )),
    }
}

/// `identity()`: `[A-Za-z0-9][A-Za-z0-9_.:@/-]{0,159}`.
pub fn identity<'a>(value: Option<&'a Value>, name: &str) -> Result<&'a str> {
    let value = text(value, name, 160)?;
    if is_identity(value) {
        Ok(value)
    } else {
        Err(Refusal::new("invalid", format!("Invalid {name}")))
    }
}

pub fn is_identity(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 160
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'@' | b'/' | b'-')
        })
}

pub fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
const MEMORY_SHORT_ID_LENGTH: usize = 8;
const REQUEST_SHORT_ID_LENGTH: usize = 10;
pub const MEMORY_ID_PATTERN: &str = "^(mem-[0123456789abcdefghjkmnpqrstvwxyz]{8}|[a-f0-9]{32})$";
pub const REQUEST_ID_PATTERN: &str = "^(req-[0123456789abcdefghjkmnpqrstvwxyz]{10}|[a-f0-9]{32})$";

/// Encode the first `len * 5` bits, most significant bit first, in lowercase
/// Crockford Base32. There must be enough input bits; no padding or modulo
/// reduction of bytes is used.
pub fn encode_crockford_bits(bytes: &[u8], len: usize) -> String {
    assert!(len <= bytes.len().saturating_mul(8) / 5);
    let mut encoded = String::with_capacity(len);
    let mut input = bytes.iter();
    let mut buffer = 0u16;
    let mut remaining = 0;
    for _ in 0..len {
        if remaining < 5 {
            buffer = (buffer << 8) | u16::from(*input.next().expect("enough input bits"));
            remaining += 8;
        }
        remaining -= 5;
        encoded.push(CROCKFORD[((buffer >> remaining) & 31) as usize] as char);
    }
    encoded
}

/// A random 50-bit recall or measurement sample identity, not a credential.
pub fn new_request_id() -> String {
    let mut bytes = [0u8; 7];
    getrandom::fill(&mut bytes).expect("operating system randomness");
    format!(
        "req-{}",
        encode_crockford_bits(&bytes, REQUEST_SHORT_ID_LENGTH)
    )
}

/// A deterministic memory identity. Salt zero hashes exactly the legacy
/// tuple; occupied IDs belonging to other tuples are resolved by the ledger
/// using successive positive salts.
pub fn derive_memory_id(owner: &Value, scope: &Value, topic: &str, salt: u32) -> String {
    let identity = if salt == 0 {
        json!([owner, scope, topic])
    } else {
        json!([owner, scope, topic, salt])
    };
    let bytes = Sha256::digest(crate::json::canonical(&identity));
    format!(
        "mem-{}",
        encode_crockford_bits(&bytes, MEMORY_SHORT_ID_LENGTH)
    )
}

fn is_short_id(value: &str, prefix: &str, length: usize) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == length && suffix.bytes().all(|b| CROCKFORD.contains(&b))
    })
}

pub fn is_memory_id(value: &str) -> bool {
    is_short_id(value, "mem-", MEMORY_SHORT_ID_LENGTH) || is_hex(value, 32)
}

pub fn is_request_id(value: &str) -> bool {
    is_short_id(value, "req-", REQUEST_SHORT_ID_LENGTH) || is_hex(value, 32)
}

/// `terms()`: lowercase ASCII identifiers plus CJK bigrams.
pub fn terms(value: &str) -> Vec<String> {
    let value = text::normalize(value);
    let chars: Vec<char> = value.chars().collect();
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut words = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if !alnum(chars[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len() && alnum(chars[index]) {
            index += 1;
        }
        while index + 1 < chars.len()
            && matches!(chars[index], '_' | '.' | '/' | ':' | '-')
            && alnum(chars[index + 1])
        {
            index += 1;
            while index < chars.len() && alnum(chars[index]) {
                index += 1;
            }
        }
        words.push(chars[start..index].iter().collect());
    }
    let cjk = |c: char| ('\u{3400}'..='\u{9fff}').contains(&c);
    let mut index = 0;
    while index < chars.len() {
        if !cjk(chars[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len() && cjk(chars[index]) {
            index += 1;
        }
        let run = &chars[start..index];
        if run.len() == 1 {
            words.push(run[0].to_string());
        } else {
            for pair in run.windows(2) {
                words.push(pair.iter().collect());
            }
        }
    }
    words
}

static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN [^-]*PRIVATE KEY-----[\s\S]*?-----END [^-]*PRIVATE KEY-----")
        .expect("private key pattern")
});

static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    let space = text::space_class();
    Regex::new(&format!(
        r#"(?i)(?:bearer[{space}]+[a-z0-9._~+/-]{{12,}}|(?:sk-|gh[pousr]_|github_pat_)[a-z0-9_-]{{16,}}|(?:api[_-]?key|access[_-]?token|password|secret)[{space}]*[:=][{space}]*["']?[^{space}"',;]{{6,}})"#
    ))
    .expect("secret pattern")
});

/// `redact()`: private keys and probable credentials.
pub fn redact(value: &str) -> String {
    let value = PRIVATE_KEY.replace_all(value, "[redacted private key]");
    SECRET
        .replace_all(&value, "[redacted credential]")
        .into_owned()
}

/// Providers a client credential may name. Each is its own principal: its
/// provider-scope memories stay private to it, while user, project and machine
/// scopes are shared by every principal holding the grant.
pub const CLIENT_PROVIDERS: [&str; 8] = [
    "operator",
    "codex",
    "claude",
    "grok",
    "deepseek-harness",
    "claude-deepseek",
    "codex-deepseek",
    "antigravity",
];

/// An authenticated client: its owner, provider, runtime and project grant.
#[derive(Debug, Clone)]
pub struct Principal {
    pub owner: String,
    pub provider: String,
    pub runtime: String,
    pub projects: Vec<String>,
    pub admin: bool,
}

impl Principal {
    pub fn from_config(data: &Value) -> Result<Self> {
        let provider = identity(data.get("provider"), "provider")?;
        if !CLIENT_PROVIDERS.contains(&provider) {
            return Err(Refusal::new(
                "provider",
                "Provider is not enrolled in this release",
            ));
        }
        let projects = match data.get("projects") {
            Some(Value::Array(items)) if !items.is_empty() => items,
            _ => {
                return Err(Refusal::new(
                    "config",
                    "Client needs explicit project grants",
                ));
            }
        };
        let projects = projects
            .iter()
            .map(|project| match project.as_str() {
                Some("*") => Ok("*".to_owned()),
                _ => identity(Some(project), "project").map(str::to_owned),
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            owner: identity(data.get("owner"), "owner")?.to_owned(),
            provider: provider.to_owned(),
            runtime: identity(data.get("runtime"), "runtime")?.to_owned(),
            projects,
            admin: truthy(data.get("admin")),
        })
    }

    /// The session binding this client may act for.
    pub fn bind(&self, data: Option<&Value>) -> Result<Value> {
        let Some(Value::Object(data)) = data else {
            return Err(Refusal::new("invalid", "Missing session binding"));
        };
        let project = identity(data.get("project"), "project")?;
        if !self.projects.iter().any(|p| p == "*") && !self.projects.iter().any(|p| p == project) {
            return Err(Refusal::with_status(
                "forbidden",
                "Project is outside this client's grant",
                403,
            ));
        }
        Ok(json!({
            "owner": self.owner,
            "provider": self.provider,
            "runtime": self.runtime,
            "project": project,
            "machine": identity(data.get("machine"), "machine")?,
            "session": identity(data.get("session"), "session")?,
        }))
    }
}

/// Python truthiness of a JSON value.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Bool(true)) => true,
    }
}

/// `scope_for()`: the scope a binding addresses for one kind.
pub fn scope_for(binding: &Value, kind: &str) -> Result<Value> {
    let field = match kind {
        "user" => "owner",
        "project" => "project",
        "machine" => "machine",
        "provider" => "provider",
        "task" => "session",
        _ => return Err(Refusal::new("scope", "Unknown memory scope")),
    };
    Ok(json!({"kind": kind, "id": binding.get(field).cloned().unwrap_or(Value::Null)}))
}

/// `visible()`: same owner, and the record's scope is the binding's.
pub fn visible(record: &Value, binding: &Value) -> bool {
    if record.get("owner") != binding.get("owner") {
        return false;
    }
    let Some(kind) = record.pointer("/scope/kind").and_then(Value::as_str) else {
        return false;
    };
    match scope_for(binding, kind) {
        Ok(scope) => record.get("scope") == Some(&scope),
        Err(_) => false,
    }
}

pub fn map(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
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

    #[test]
    fn identities_and_terms() {
        assert!(is_identity("example.local.memory-diagnostics"));
        assert!(!is_identity("-x") && !is_identity("a b"));
        assert_eq!(
            terms("Builder PATH_x v1.2.3 内存优化"),
            vec!["builder", "path_x", "v1.2.3", "内存", "存优", "优化"]
        );
    }

    #[test]
    fn crockford_bits_use_the_full_alphabet_without_padding() {
        assert_eq!(encode_crockford_bits(&[], 0), "");
        for (index, digit) in CROCKFORD.iter().enumerate() {
            assert_eq!(
                encode_crockford_bits(&[(index as u8) << 3], 1),
                char::from(*digit).to_string()
            );
        }
        assert_eq!(encode_crockford_bits(&[0; 7], 10), "0000000000");
        assert_eq!(encode_crockford_bits(&[255; 7], 10), "zzzzzzzzzz");
        let bytes = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd];
        assert_eq!(encode_crockford_bits(&bytes[..5], 8), "04hmasw9");
        assert_eq!(encode_crockford_bits(&bytes, 8), "04hmasw9");
        assert_eq!(encode_crockford_bits(&bytes, 10), "04hmasw9nf");
        let mut low_bits = bytes;
        low_bits[6] |= 63;
        // The six unused low bits cannot change the ten output characters.
        assert_eq!(encode_crockford_bits(&low_bits, 10), "04hmasw9nf");
    }

    #[test]
    fn memory_ids_hash_the_canonical_identity_with_optional_salt() {
        let owner = json!("owner");
        let scope = json!({"kind": "project", "id": "alpha"});
        assert_eq!(
            derive_memory_id(&owner, &scope, "topic.test", 0),
            "mem-jp7swtrw"
        );
        assert_eq!(
            derive_memory_id(&owner, &scope, "topic.test", 1),
            "mem-6fbaygwh"
        );
        assert_eq!(
            derive_memory_id(&owner, &scope, "topic.test", 2),
            "mem-x00gsp9x"
        );
        assert_eq!(
            derive_memory_id(
                &owner,
                &json!({"id": "alpha", "kind": "project"}),
                "topic.test",
                0
            ),
            derive_memory_id(&owner, &scope, "topic.test", 0)
        );
    }

    #[test]
    fn short_ids_are_typed_and_strict_but_legacy_hex_is_accepted() {
        let legacy = "0123456789abcdef0123456789abcdef";
        assert!(is_memory_id(legacy) && is_request_id(legacy));
        let memory = "mem-0123abcx";
        assert!(is_memory_id(memory) && !is_request_id(memory));
        let request = new_request_id();
        assert!(request.starts_with("req-"));
        assert_eq!(request.len(), 14);
        assert!(is_request_id(&request) && !is_memory_id(&request));
        let mem_pattern = Regex::new(MEMORY_ID_PATTERN).unwrap();
        let req_pattern = Regex::new(REQUEST_ID_PATTERN).unwrap();
        for invalid in [
            "",
            "mem-0123abc",
            "mem-0123abcxy",
            "mem-0123abcxyz",
            "mem-0123abci",
            "mem-0123abcl",
            "mem-0123abco",
            "mem-0123abcu",
            "mem-0123abcZ",
            "MEM-0123abcx",
            "mem-0123abcx@1",
            "mem-0123abcx\n",
            "mem-../abcxy",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert!(!is_memory_id(invalid), "{invalid:?}");
            assert!(!is_request_id(invalid), "{invalid:?}");
            assert!(!mem_pattern.is_match(invalid), "{invalid:?}");
        }
        for invalid in [
            "",
            "req-0123abcx",
            "req-0123abcxy",
            "req-0123abcxyzz",
            "req-0123abcxyi",
            "req-0123abcxyl",
            "req-0123abcxyo",
            "req-0123abcxyu",
            "req-0123abcxyZ",
            "REQ-0123abcxyz",
            "req-0123abcxyz@1",
            "req-0123abcxyz\n",
            "req-../abcxyz",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert!(!is_request_id(invalid), "{invalid:?}");
            assert!(!req_pattern.is_match(invalid), "{invalid:?}");
        }
        assert!(mem_pattern.is_match(memory) && mem_pattern.is_match(legacy));
        assert!(req_pattern.is_match(&request) && req_pattern.is_match(legacy));
        assert!(!mem_pattern.is_match(&request) && !req_pattern.is_match(memory));
    }

    #[test]
    fn every_enrolled_provider_is_its_own_principal() {
        let config = |provider: &str| {
            json!({
                "owner": "alice",
                "provider": provider,
                "runtime": "local",
                "projects": ["example"],
            })
        };
        for provider in CLIENT_PROVIDERS {
            let principal = Principal::from_config(&config(provider)).unwrap();
            let bound = principal
                .bind(Some(
                    &json!({"project": "example", "machine": "host-b", "session": "s1"}),
                ))
                .unwrap();
            assert_eq!(bound["provider"], provider);
            assert_eq!(scope_for(&bound, "provider").unwrap()["id"], provider);
        }
        assert!(CLIENT_PROVIDERS.contains(&"antigravity"));
        assert!(Principal::from_config(&config("unknown")).is_err());
    }

    #[test]
    fn redaction() {
        assert_eq!(redact("access_token=abcdef12345"), "[redacted credential]");
        assert_eq!(redact("token=abcdef12345"), "token=abcdef12345");
        assert_eq!(
            redact("Bearer abcdefghijklmnop rest"),
            "[redacted credential] rest"
        );
        assert_eq!(redact("nothing here"), "nothing here");
    }
}
