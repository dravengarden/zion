//! Shared text validation, normalization, redaction and JSON helpers.

use super::{Refusal, Result};
use crate::text;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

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

pub fn map(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

#[cfg(test)]
mod tests {
    use super::*;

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
