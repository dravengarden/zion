//! Python `str` semantics the stored data depends on.
//!
//! Indexes, evidence spans and digests were produced by CPython 3.14. The
//! character classes and case maps come from that interpreter
//! (`tools/gen_unicode.py`), so every predicate here answers exactly as the
//! corresponding Python expression does.

use crate::unicode_tables as tables;
use unicode_normalization::UnicodeNormalization;

fn within(table: &[(u32, u32)], c: char) -> bool {
    let code = c as u32;
    table
        .binary_search_by(|&(start, end)| {
            if end < code {
                std::cmp::Ordering::Less
            } else if start > code {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

fn mapped(table: &'static [(u32, &'static str)], c: char) -> Option<&'static str> {
    table
        .binary_search_by_key(&(c as u32), |&(code, _)| code)
        .ok()
        .map(|index| table[index].1)
}

/// `re` `\w` for a `str` pattern.
pub fn is_word(c: char) -> bool {
    within(tables::RE_WORD, c)
}

/// `re` `\d` for a `str` pattern.
pub fn is_digit(c: char) -> bool {
    within(tables::RE_DIGIT, c)
}

/// `re` `\s` for a `str` pattern.
pub fn is_re_space(c: char) -> bool {
    within(tables::RE_SPACE, c)
}

/// `str.isspace()` for one character; also what `strip()`/`split()` remove.
pub fn is_space(c: char) -> bool {
    within(tables::IS_SPACE, c)
}

/// `str.isalpha()` for one character.
pub fn is_alpha(c: char) -> bool {
    within(tables::IS_ALPHA, c)
}

/// `str.casefold()`.
pub fn casefold(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match mapped(tables::CASEFOLD, c) {
            Some(folded) => out.push_str(folded),
            None => out.push(c),
        }
    }
    out
}

/// `str.lower()`.
pub fn lower(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match mapped(tables::LOWER, c) {
            Some(lowered) => out.push_str(lowered),
            None => out.push(c),
        }
    }
    out
}

/// `unicodedata.normalize("NFKC", value)` at CPython's Unicode version.
///
/// Normalization of assigned characters is stable across Unicode versions, so
/// only characters the production version leaves unassigned can differ from
/// the crate's newer tables. They are starters there, so they pass through
/// unchanged and separate independently normalized segments.
pub fn nfkc(value: &str) -> String {
    if !value.chars().any(|c| within(tables::UNASSIGNED, c)) {
        return value.nfkc().collect();
    }
    let mut out = String::with_capacity(value.len());
    let mut segment = String::new();
    for c in value.chars() {
        if within(tables::UNASSIGNED, c) {
            out.extend(segment.nfkc());
            segment.clear();
            out.push(c);
        } else {
            segment.push(c);
        }
    }
    out.extend(segment.nfkc());
    out
}

/// `normalize` in retrieval: NFKC, then full case folding.
pub fn normalize(value: &str) -> String {
    casefold(&nfkc(value))
}

/// `str.strip()`.
pub fn strip(value: &str) -> &str {
    value.trim_matches(is_space)
}

/// `str.rstrip()`.
pub fn rstrip(value: &str) -> &str {
    value.trim_end_matches(is_space)
}

/// `bool(value.strip())`.
pub fn has_content(value: &str) -> bool {
    value.chars().any(|c| !is_space(c))
}

/// `str.splitlines()`: every Python line boundary, `\r\n` counting once.
pub fn splitlines(value: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = value.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        let boundary = matches!(
            c,
            '\n' | '\r'
                | '\u{0B}'
                | '\u{0C}'
                | '\u{1C}'
                | '\u{1D}'
                | '\u{1E}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if boundary {
            lines.push(&value[start..index]);
            let mut end = index + c.len_utf8();
            if c == '\r'
                && let Some(&(next, '\n')) = chars.peek()
            {
                chars.next();
                end = next + 1;
            }
            start = end;
        }
    }
    if start < value.len() {
        lines.push(&value[start..]);
    }
    lines
}

/// `value.encode()[:limit].decode("utf-8", errors="ignore")`: a byte prefix
/// that drops a split trailing character.
pub fn utf8_prefix(value: &str, limit: usize) -> &str {
    if value.len() <= limit {
        return value;
    }
    let mut end = limit;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// `len(value)` in code points.
pub fn length(value: &str) -> usize {
    value.chars().count()
}

/// `value[:count]` in code points.
pub fn prefix_chars(value: &str, count: usize) -> &str {
    match value.char_indices().nth(count) {
        Some((index, _)) => &value[..index],
        None => value,
    }
}

/// A regex character class (for the `regex` crate) matching exactly a table.
pub fn class(table: &[(u32, u32)]) -> String {
    let mut out = String::new();
    for &(start, end) in table {
        if start == end {
            out.push_str(&format!("\\x{{{start:X}}}"));
        } else {
            out.push_str(&format!("\\x{{{start:X}}}-\\x{{{end:X}}}"));
        }
    }
    out
}

pub fn word_class() -> String {
    class(tables::RE_WORD)
}

pub fn digit_class() -> String {
    class(tables::RE_DIGIT)
}

pub fn space_class() -> String {
    class(tables::RE_SPACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_case_maps() {
        assert_eq!(casefold("Straße ΣΑΣ"), "strasse σασ");
        assert_eq!(lower("İ"), "i\u{307}");
        assert_eq!(normalize("ＡＢＣ①"), "abc1");
    }

    #[test]
    fn python_lines_and_space() {
        assert_eq!(splitlines("a\r\nb\rc\u{2028}d\n"), vec!["a", "b", "c", "d"]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(strip("\u{1C} x \u{3000}"), "x");
        assert!(is_word('_') && is_word('²') && !is_word('\u{301}'));
        assert!(is_digit('٣') && !is_digit('²'));
    }

    #[test]
    fn byte_prefix_drops_partial_character() {
        assert_eq!(utf8_prefix("你好", 4), "你");
        assert_eq!(prefix_chars("你好吗", 2), "你好");
    }
}
