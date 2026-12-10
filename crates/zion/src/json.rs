//! Canonical compact UTF-8 JSON and stable numeric spelling.
//!
//! `canonical` reproduces `json.dumps(value, ensure_ascii=False,
//! sort_keys=True, separators=(",", ":"))` byte for byte. Operation keys,
//! fingerprints and journal entries are SHA-256 digests of that encoding, so
//! a different float or escape spelling would change identities.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub fn canonical(value: &Value) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    write(value, &mut out);
    out
}

pub fn canonical_string(value: &Value) -> String {
    String::from_utf8(canonical(value)).expect("canonical JSON is UTF-8")
}

/// `hashlib.sha256(canonical(value)).hexdigest()`.
pub fn digest(value: &Value) -> String {
    hex(&Sha256::digest(canonical(value)))
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}

fn write(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) => match parsed(number) {
            Parsed::Int(token) => out.extend_from_slice(token.as_bytes()),
            Parsed::Float(value) => out.extend_from_slice(float_repr(value).as_bytes()),
        },
        Value::String(text) => string(text, out),
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            // Python sorts str keys by code point; UTF-8 byte order is the same.
            keys.sort();
            out.push(b'{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                string(key, out);
                out.push(b':');
                write(&map[key.as_str()], out);
            }
            out.push(b'}');
        }
    }
}

fn string(text: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for c in text.chars() {
        match c {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\t' => out.extend_from_slice(b"\\t"),
            '\u{08}' => out.extend_from_slice(b"\\b"),
            '\u{0C}' => out.extend_from_slice(b"\\f"),
            c if (c as u32) < 0x20 => {
                out.extend_from_slice(format!("\\u{:04x}", c as u32).as_bytes());
            }
            c => {
                let mut buffer = [0; 4];
                out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
    out.push(b'"');
}

/// Python `type(value) is int` for a JSON number: no fraction or exponent.
pub fn is_int(number: &serde_json::Number) -> bool {
    matches!(parsed(number), Parsed::Int(_))
}

/// A JSON number as Python's `json` module reads it.
pub enum Parsed {
    /// An `int` of any size, as its canonical decimal spelling.
    Int(String),
    /// A `float`, which may be infinite after overflow (`1e400`).
    Float(f64),
}

/// Numbers keep their source token (`arbitrary_precision`), so integers
/// beyond 64 bits stay exact like Python ints instead of becoming floats.
pub fn parsed(number: &serde_json::Number) -> Parsed {
    let token = number.to_string();
    if token.contains(['.', 'e', 'E']) {
        Parsed::Float(token.parse().unwrap_or(f64::NAN))
    } else if token == "-0" {
        Parsed::Int("0".into())
    } else {
        Parsed::Int(token)
    }
}

/// `float.__repr__`: the shortest round-trip digits, fixed notation when the
/// decimal exponent is in (-4, 16], otherwise `d.ddde±XX`.
pub fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    // Rust's LowerExp prints the shortest round-trip mantissa.
    let formatted = format!("{:e}", value.abs());
    let (mantissa, exponent) = formatted.split_once('e').expect("exponent form");
    let exponent: i32 = exponent.parse().expect("exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let point = exponent + 1;
    let sign = if value < 0.0 { "-" } else { "" };
    let count = digits.len() as i32;
    if point <= -4 || point > 16 {
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exp = point - 1;
        let exp_sign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{first}{fraction}e{exp_sign}{:02}", exp.abs());
    }
    if point <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-point) as usize))
    } else if point >= count {
        format!("{sign}{digits}{}.0", "0".repeat((point - count) as usize))
    } else {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{sign}{whole}.{fraction}")
    }
}

/// `round(value, digits)` for the non-negative measurements Zion rounds.
pub fn round(value: f64, digits: i32) -> f64 {
    // CPython rounds the exact binary value correctly; formatting with a fixed
    // precision does the same, then parsing yields the nearest double.
    format!("{value:.prec$}", prec = digits as usize)
        .parse()
        .unwrap_or(value)
}

pub fn number(value: f64) -> Value {
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

/// Python `type(value) is int`: a JSON integer, never a bool or float.
pub fn as_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) if is_int(number) => number.as_i64(),
        _ => None,
    }
}

pub fn object(pairs: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

/// `json.loads` for request bodies and instance files.
pub fn parse(raw: &[u8]) -> Result<Value, serde_json::Error> {
    serde_json::from_slice(raw)
}

/// `json.loads` for untrusted nested documents (tool output), whose nesting
/// CPython accepts far beyond serde's default limit.
pub fn parse_deep(raw: &str) -> Option<Value> {
    let mut depth = 0usize;
    let mut maximum = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    for byte in raw.bytes() {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => quoted = true,
            b'[' | b'{' => {
                depth += 1;
                maximum = maximum.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    // CPython raises RecursionError near its recursion limit.
    if maximum > 990 {
        return None;
    }
    let mut deserializer = serde_json::Deserializer::from_str(raw);
    deserializer.disable_recursion_limit();
    let value = serde::Deserialize::deserialize(&mut deserializer).ok()?;
    deserializer.end().ok()?;
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn float_spelling_is_canonical() {
        for (value, expected) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1e-05, "1e-05"),
            (0.0001, "0.0001"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (123.456, "123.456"),
            (-2.5e-07, "-2.5e-07"),
            (12345678901234567.0, "1.2345678901234568e+16"),
            (4.56789, "4.56789"),
            (0.35, "0.35"),
        ] {
            assert_eq!(float_repr(value), expected, "{value}");
        }
    }

    #[test]
    fn canonical_json_encoding_and_digest_are_stable() {
        let value = json!({"b": [1, 2.5, null, true], "a": "é\n\u{1}\"\\/", "ä": {}});
        assert_eq!(
            canonical_string(&value),
            "{\"a\":\"é\\n\\u0001\\\"\\\\/\",\"b\":[1,2.5,null,true],\"ä\":{}}"
        );
        assert_eq!(
            digest(&json!(["owner", "claude", "op"])),
            "93a5839fc2507fe74fcaeebc9f45a33433d9b3ed54d9af93dbfc724ea3fcea81"
        );
    }

    #[test]
    fn rounding_preserves_binary_value() {
        assert_eq!(round(2.675, 2), 2.67);
        assert_eq!(round(1.23456789, 5), 1.23457);
        assert_eq!(round(0.5, 0), 0.0);
    }
}
