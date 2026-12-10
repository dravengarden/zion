//! Locating a supporting excerpt in an observed event.
//!
//! Offsets are code point indices, as in the Python implementation, so a
//! normalized match stores exactly the span CPython would have stored.

use crate::json;
use crate::model::{Refusal, Result};
use crate::text;
use serde_json::{Map, Value};

/// A normalized match needs enough visible characters to identify one span.
const NORMALIZED_MINIMUM: usize = 12;

/// A text view and, for each of its characters, the source code point index.
type Form = (Vec<char>, Vec<usize>);

fn escape(follower: char) -> Option<char> {
    Some(match follower {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '"' => '"',
        '\\' => '\\',
        '/' => '/',
        'b' => '\u{08}',
        'f' => '\u{0C}',
        _ => return None,
    })
}

fn source(offsets: Option<&[usize]>, index: usize) -> usize {
    offsets.map_or(index, |offsets| offsets[index])
}

/// Decode JSON-style escapes, mapping each decoded character to a source offset.
fn unescape(value: &[char], offsets: Option<&[usize]>) -> Form {
    let (mut out, mut mapped) = (
        Vec::with_capacity(value.len()),
        Vec::with_capacity(value.len()),
    );
    let mut index = 0;
    while index < value.len() {
        let c = value[index];
        if c == '\\' && index + 1 < value.len() {
            let follower = value[index + 1];
            if let Some(decoded) = escape(follower) {
                out.push(decoded);
                mapped.push(source(offsets, index));
                index += 2;
                continue;
            }
            if follower == 'u' && index + 6 <= value.len() {
                let hex: String = value[index + 2..index + 6].iter().collect();
                if hex.chars().all(|c| c.is_ascii_hexdigit())
                    && let Ok(code) = u32::from_str_radix(&hex, 16)
                    && !(0xD800..=0xDFFF).contains(&code)
                    && let Some(decoded) = char::from_u32(code)
                {
                    out.push(decoded);
                    mapped.push(source(offsets, index));
                    index += 6;
                    continue;
                }
            }
        }
        out.push(c);
        mapped.push(source(offsets, index));
        index += 1;
    }
    (out, mapped)
}

/// `\x1b\[[0-9;?]*[ -/]*[@-~]` at `index`; its end, if it matches.
fn ansi(value: &[char], index: usize) -> Option<usize> {
    if value.get(index) != Some(&'\u{1b}') || value.get(index + 1) != Some(&'[') {
        return None;
    }
    let mut at = index + 2;
    while value
        .get(at)
        .is_some_and(|c| c.is_ascii_digit() || matches!(c, ';' | '?'))
    {
        at += 1;
    }
    while value.get(at).is_some_and(|c| (' '..='/').contains(c)) {
        at += 1;
    }
    value
        .get(at)
        .filter(|c| ('@'..='~').contains(*c))
        .map(|_| at + 1)
}

/// Drop terminal colour codes and collapse whitespace runs, keeping source offsets.
fn fold(value: &[char], offsets: Option<&[usize]>) -> Form {
    let (mut out, mut mapped) = (
        Vec::with_capacity(value.len()),
        Vec::with_capacity(value.len()),
    );
    let mut index = 0;
    let mut space = false;
    while index < value.len() {
        if let Some(end) = ansi(value, index) {
            index = end;
            continue;
        }
        let c = value[index];
        if text::is_space(c) {
            space = true;
        } else {
            if space && !out.is_empty() {
                out.push(' ');
                mapped.push(source(offsets, index));
            }
            out.push(c);
            mapped.push(source(offsets, index));
            space = false;
        }
        index += 1;
    }
    (out, mapped)
}

/// `[ \t]*\d{1,6}(?:[:|\t-]|→)[ \t]?` at the start of a line.
fn gutter(line: &[char]) -> usize {
    let mut at = 0;
    while line.get(at).is_some_and(|c| matches!(c, ' ' | '\t')) {
        at += 1;
    }
    let digits = line[at..]
        .iter()
        .take_while(|c| text::is_digit(**c))
        .count();
    if !(1..=6).contains(&digits) {
        return 0;
    }
    at += digits;
    if !line
        .get(at)
        .is_some_and(|c| matches!(c, ':' | '|' | '\t' | '-' | '\u{2192}'))
    {
        return 0;
    }
    at += 1;
    if line.get(at).is_some_and(|c| matches!(c, ' ' | '\t')) {
        at += 1;
    }
    at
}

/// Drop numbered-line prefixes (grep -n, cat -n, editor views) and "--" separators.
fn strip_gutters(value: &[char], offsets: &[usize]) -> Form {
    let (mut out, mut mapped) = (
        Vec::with_capacity(value.len()),
        Vec::with_capacity(value.len()),
    );
    let mut start = 0;
    for line in value.split(|c| *c == '\n') {
        let end = start + line.len();
        let stripped: String = line.iter().collect();
        if text::strip(&stripped) == "--" {
            start = end + 1;
            continue;
        }
        let skip = gutter(line);
        out.extend_from_slice(&line[skip..]);
        out.push('\n');
        mapped.extend_from_slice(&offsets[start + skip..end]);
        mapped.push(if end < offsets.len() {
            offsets[end]
        } else {
            offsets[offsets.len() - 1]
        });
        start = end + 1;
    }
    (out, mapped)
}

/// Whitespace-folded views of a text, before and after decoding escapes.
///
/// Source text may also be viewed without line-number gutters; a quote never
/// is, so a quotation starting with a number keeps it.
fn normalized_forms(value: &[char], gutters: bool) -> Vec<Form> {
    let mut forms = vec![fold(value, None)];
    let decoded = unescape(value, None);
    forms.push(fold(&decoded.0, Some(&decoded.1)));
    if gutters && !decoded.0.is_empty() {
        let stripped = strip_gutters(&decoded.0, &decoded.1);
        forms.push(fold(&stripped.0, Some(&stripped.1)));
    }
    let mut unique: Vec<Form> = Vec::new();
    for form in forms {
        if unique.iter().all(|other| other.0 != form.0) {
            unique.push(form);
        }
    }
    unique
}

fn find(haystack: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The haystack substring whose visible characters equal the quote.
///
/// Extractors reproduce whitespace, JSON escapes and colour codes unreliably.
/// Equality after folding those is still verbatim evidence, so the source's own
/// span becomes the stored excerpt; paraphrase and joined fragments never match.
pub fn normalized_span(haystack: &str, quote: &str) -> Option<String> {
    let quote: Vec<char> = quote.chars().collect();
    let mut needles: Vec<Vec<char>> = Vec::new();
    for (form, _) in normalized_forms(&quote, false) {
        if form.len() >= NORMALIZED_MINIMUM && !needles.contains(&form) {
            needles.push(form);
        }
    }
    let source: Vec<char> = haystack.chars().collect();
    for (folded, offsets) in normalized_forms(&source, true) {
        for needle in &needles {
            if let Some(start) = find(&folded, needle) {
                let end = start + needle.len() - 1;
                return Some(source[offsets[start]..=offsets[end]].iter().collect());
            }
        }
    }
    None
}

fn pointer_segment(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// `quote_location()`: locate a supporting excerpt; a normalized hit returns the
/// exact source span as `quote`.
pub fn quote_location(event: &Map<String, Value>, quote: &str) -> Result<Map<String, Value>> {
    let body = event
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if body.contains(quote) {
        return Ok(Map::new());
    }
    let mut strings: Vec<(String, String)> = Vec::new();
    if event.get("role").and_then(Value::as_str) == Some("tool") {
        // Native adapters can serialize public tool output as JSON. A quotation
        // must match ONE decoded string; no synthesis across fields. Keep its
        // JSON Pointer as auditable source provenance.
        let root = json::parse_deep(body);
        let mut pending: Vec<(Option<&Value>, String, usize)> =
            vec![(root.as_ref(), String::new(), 0)];
        for _ in 0..2048 {
            let Some((value, pointer, depth)) = pending.pop() else {
                break;
            };
            if let Some(Value::String(text)) = value {
                if text.contains(quote) {
                    let mut found = Map::new();
                    found.insert("source_encoding".into(), "json-string".into());
                    found.insert("source_pointer".into(), pointer.into());
                    return Ok(found);
                }
                strings.push((text.clone(), pointer.clone()));
            }
            if depth >= 16 {
                continue;
            }
            match value {
                Some(Value::Object(map)) => {
                    for (key, child) in map {
                        pending.push((
                            Some(child),
                            format!("{pointer}/{}", pointer_segment(key)),
                            depth + 1,
                        ));
                    }
                }
                Some(Value::Array(items)) => {
                    for (index, child) in items.iter().enumerate() {
                        pending.push((Some(child), format!("{pointer}/{index}"), depth + 1));
                    }
                }
                _ => continue,
            }
            if pending.len() > 2048 {
                break;
            }
        }
    }
    // Decoded strings keep their pointer provenance; raw text covers plain
    // events and tool output whose serialization was truncated mid-document.
    for (value, pointer) in &strings {
        if let Some(span) = normalized_span(value, quote) {
            let mut found = Map::new();
            found.insert("quote".into(), span.into());
            found.insert("source_match".into(), "normalized".into());
            found.insert("source_encoding".into(), "json-string".into());
            found.insert("source_pointer".into(), pointer.clone().into());
            return Ok(found);
        }
    }
    if let Some(span) = normalized_span(body, quote) {
        let mut found = Map::new();
        found.insert("quote".into(), span.into());
        found.insert("source_match".into(), "normalized".into());
        return Ok(found);
    }
    Err(Refusal::new(
        "evidence",
        "Supporting excerpt does not occur in the source",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_survive_whitespace_escapes_and_gutters() {
        assert_eq!(
            normalized_span(
                "prefix  hello\n   world of tests suffix",
                "hello world of tests"
            )
            .as_deref(),
            Some("hello\n   world of tests")
        );
        assert_eq!(
            normalized_span(
                "12: first line here\n13: second line",
                "first line here second line"
            )
            .as_deref(),
            Some("first line here\n13: second line")
        );
        assert_eq!(normalized_span("a\\nb", "nothing similar at all"), None);
    }

    #[test]
    fn json_pointer_provenance() {
        let event: Map<String, Value> = serde_json::from_str(
            r#"{"role":"tool","text":"{\"out\":{\"a/b\":\"needle\\nin a haystack\"}}"}"#,
        )
        .unwrap();
        let found = quote_location(&event, "needle\nin a").unwrap();
        assert_eq!(found["source_pointer"], "/out/a~1b");
    }
}
