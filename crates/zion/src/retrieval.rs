//! Deterministic scoped lexical retrieval. Indexes are disposable, never authority.

use crate::model::{Instant, Refusal, Result, instant_now, terms, timestamp, visible};
use crate::text;
use fancy_regex::Regex;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock};

pub const POLICY: &str = "scoped-lexical-v4";
pub const SCOPES: [&str; 5] = ["user", "project", "machine", "provider", "task"];
pub const KINDS: [&str; 5] = ["fact", "preference", "procedure", "decision", "pitfall"];
/// A candidate nobody confirmed within this window leaves learning inputs and
/// search; its record stays, and new evidence may still revise the same topic.
pub const CANDIDATE_SECONDS: i64 = 14 * 86400;

/// Automatic recall needs a subject beyond conversational filler. Explicit
/// search and learning deduplication retain their existing lexical semantics.
static CONTEXT_STOP: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    "a an and are as at be by can do for from how i in is it me of on or our please \
     that the this to use we with you your 用户 要求 需要 可以 希望 这个 现在 继续 \
     帮我 一下 我们 怎么 什么 一个 应该 进行 以及"
        .split_whitespace()
        .collect()
});

static PROTECTED: LazyLock<Regex> = LazyLock::new(|| {
    let w = text::word_class();
    let d = text::digit_class();
    Regex::new(&format!(
        r"(?i)(?<![{w}./:-])(?:[a-f0-9]{{16,}}|v?[{d}]+(?:\.[{d}]+){{1,}}(?:[-+][{w}.]+)?|[a-z][a-z0-9_]*(?:-[a-z][a-z0-9_]*)*-[{d}]+(?:-[{d}]+)*)(?![{w}./:-])"
    ))
    .expect("protected pattern")
});

static SYMBOL: LazyLock<Regex> = LazyLock::new(|| {
    let w = text::word_class();
    Regex::new(&format!(
        r"(?<![{w}])(?:E[A-Z0-9_]{{2,}}|[A-Z][A-Z0-9]*_[A-Z0-9_]+)(?![{w}])"
    ))
    .expect("symbol pattern")
});

fn findall(pattern: &Regex, value: &str) -> Vec<String> {
    pattern
        .find_iter(value)
        .filter_map(std::result::Result::ok)
        .map(|found| found.as_str().to_owned())
        .collect()
}

/// A record's term weights, sorted by term for binary search.
pub type Counts = Box<[(Arc<str>, f64)]>;

/// Shares one string per term across every record's counts.
#[derive(Default)]
pub struct Interner(HashSet<Arc<str>>);

impl Interner {
    pub fn intern(&mut self, value: &str) -> Arc<str> {
        if let Some(existing) = self.0.get(value) {
            return existing.clone();
        }
        let shared: Arc<str> = Arc::from(value);
        self.0.insert(shared.clone());
        shared
    }
}

fn add(counts: &mut IndexMap<String, f64>, term: String, weight: f64) {
    *counts.entry(term).or_insert(0.0) += weight;
}

/// Runs of `[\w]+(?:[./:-][\w]+)*`.
fn words(value: &str) -> Vec<String> {
    let chars: Vec<char> = value.chars().collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if !text::is_word(chars[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len() && text::is_word(chars[index]) {
            index += 1;
        }
        while index + 1 < chars.len()
            && matches!(chars[index], '.' | '/' | ':' | '-')
            && text::is_word(chars[index + 1])
        {
            index += 1;
            while index < chars.len() && text::is_word(chars[index]) {
                index += 1;
            }
        }
        found.push(chars[start..index].iter().collect());
    }
    found
}

/// `re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", word)` then
/// `re.sub(r"([A-Z])([A-Z][a-z])", r"\1 \2", ...)`.
fn camel_split(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut first = Vec::with_capacity(chars.len() + 4);
    let mut index = 0;
    while index < chars.len() {
        if index + 1 < chars.len()
            && (chars[index].is_ascii_lowercase() || chars[index].is_ascii_digit())
            && chars[index + 1].is_ascii_uppercase()
        {
            first.extend([chars[index], ' ', chars[index + 1]]);
            index += 2;
        } else {
            first.push(chars[index]);
            index += 1;
        }
    }
    let mut second = String::with_capacity(first.len() + 4);
    let mut index = 0;
    while index < first.len() {
        if index + 2 < first.len()
            && first[index].is_ascii_uppercase()
            && first[index + 1].is_ascii_uppercase()
            && first[index + 2].is_ascii_lowercase()
        {
            second.push(first[index]);
            second.push(' ');
            second.push(first[index + 1]);
            second.push(first[index + 2]);
            index += 3;
        } else {
            second.push(first[index]);
            index += 1;
        }
    }
    second
}

/// Runs of `[^\W_]+`.
fn alnum_runs(value: &str) -> Vec<String> {
    let mut runs = Vec::new();
    let mut current = String::new();
    for c in value.chars() {
        if text::is_word(c) && c != '_' {
            current.push(c);
        } else if !current.is_empty() {
            runs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

/// `analyze()`: exact tokens; additional identifier components carry less weight.
pub fn analyze(value: &str) -> IndexMap<String, f64> {
    let original = text::nfkc(value);
    let mut counts = IndexMap::new();
    for term in terms(&original) {
        add(&mut counts, term, 1.0);
    }
    for word in words(&original) {
        let whole = text::normalize(&word);
        let mut additions: IndexSet<String> = IndexSet::new();
        if let Some((_, last)) = word.rsplit_once('/') {
            additions.insert(text::normalize(last));
        }
        for part in alnum_runs(&camel_split(&word)) {
            additions.insert(text::normalize(&part));
        }
        for part in additions {
            if part != whole {
                add(&mut counts, part, 0.35);
            }
        }
        // The narrow identifier tokenizer has no kana, accented-word or Hangul tokens.
        if !counts.contains_key(&whole) && word.chars().any(|c| text::is_alpha(c) && !c.is_ascii())
        {
            add(&mut counts, whole, 1.0);
        }
    }
    counts
}

/// `filters()`: optional narrowing by scopes, topics and kinds.
pub fn filters(value: Option<&Value>) -> Result<Map<String, Value>> {
    let value = match value {
        None | Some(Value::Null) => return Ok(Map::new()),
        Some(Value::Object(map)) => map,
        Some(_) => return Err(invalid_filters()),
    };
    if value
        .keys()
        .any(|key| !matches!(key.as_str(), "scopes" | "topics" | "kinds"))
    {
        return Err(invalid_filters());
    }
    for (key, choices) in value {
        let Some(choices) = choices.as_array() else {
            return Err(choice_error());
        };
        if choices.is_empty()
            || choices.len() > 32
            || choices.iter().any(|v| match v.as_str() {
                Some(text) => text.is_empty() || text::length(text) > 160,
                None => true,
            })
        {
            return Err(choice_error());
        }
        let allowed: Option<&[&str]> = match key.as_str() {
            "scopes" => Some(&SCOPES),
            "kinds" => Some(&KINDS),
            _ => None,
        };
        if let Some(allowed) = allowed
            && choices
                .iter()
                .any(|v| !allowed.contains(&v.as_str().unwrap_or_default()))
        {
            return Err(Refusal::new("invalid", format!("Unknown {key} filter")));
        }
    }
    Ok(value.clone())
}

fn invalid_filters() -> Refusal {
    Refusal::new(
        "invalid",
        "Filters may narrow scopes, topics and kinds only",
    )
}

fn choice_error() -> Refusal {
    Refusal::new(
        "invalid",
        "Filter choices must be a nonempty bounded string array",
    )
}

fn field<'a>(record: &'a Value, name: &str) -> &'a Value {
    record.get(name).unwrap_or(&Value::Null)
}

pub fn stale_candidate_at(record: &Value, now: Instant) -> Result<bool> {
    if field(record, "state") != "candidate" {
        return Ok(false);
    }
    let updated = timestamp(field(record, "updated_at").as_str().unwrap_or_default())?;
    // timedelta.total_seconds() > CANDIDATE_SECONDS
    Ok((now - updated) as f64 / 1e6 > CANDIDATE_SECONDS as f64)
}

pub fn stale_candidate(record: &Value) -> Result<bool> {
    stale_candidate_at(record, instant_now())
}

pub fn eligible(
    record: &Value,
    binding: &Value,
    selected: &Map<String, Value>,
    candidates: bool,
) -> Result<bool> {
    if !visible(record, binding) {
        return Ok(false);
    }
    let state = field(record, "state");
    if state != "active" && !(candidates && state == "candidate" && !stale_candidate(record)?) {
        return Ok(false);
    }
    if let Some(expires) = record
        .get("expires_at")
        .filter(|v| crate::model::truthy(Some(v)))
        && timestamp(expires.as_str().unwrap_or_default())? <= instant_now()
    {
        return Ok(false);
    }
    for (key, name) in [("scopes", "scope"), ("topics", "topic"), ("kinds", "kind")] {
        let Some(Value::Array(choices)) = selected.get(key) else {
            continue;
        };
        let value = if name == "scope" {
            record.pointer("/scope/kind")
        } else {
            record.get(name)
        };
        if !choices.iter().any(|choice| Some(choice) == value) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn one_edit(left: &str, right: &str) -> bool {
    let (mut left, mut right): (Vec<char>, Vec<char>) =
        (left.chars().collect(), right.chars().collect());
    if left.len().abs_diff(right.len()) > 1 {
        return false;
    }
    if left.len() == right.len() {
        return left.iter().zip(&right).filter(|(a, b)| a != b).count() == 1;
    }
    if left.len() > right.len() {
        std::mem::swap(&mut left, &mut right);
    }
    for (index, (a, b)) in left.iter().zip(&right).enumerate() {
        if a != b {
            return left[index..] == right[index + 1..];
        }
    }
    true
}

/// A record's cached term vector, keyed by its revision.
pub struct Indexed {
    pub revision: i64,
    pub counts: Counts,
    pub haystack: String,
    pub length: f64,
}

impl Indexed {
    pub fn count(&self, term: &str) -> Option<f64> {
        self.counts
            .binary_search_by(|(t, _)| t.as_ref().cmp(term))
            .ok()
            .map(|i| self.counts[i].1)
    }

    pub fn has(&self, term: &str) -> bool {
        self.count(term).is_some()
    }
}

/// Corpus statistics for one authorized set of records.
pub struct Statistics {
    frequency: IndexMap<Arc<str>, usize>,
    mean: f64,
    vocabulary: Vec<Arc<str>>,
}

/// The disposable retrieval cache of one store.
#[derive(Default)]
pub struct SearchIndex {
    pub entries: HashMap<String, Arc<Indexed>>,
    statistics: IndexMap<u64, Arc<Statistics>>,
    interner: Interner,
}

impl SearchIndex {
    pub fn forget(&mut self, id: &str) {
        self.entries.remove(id);
    }

    /// The cache shared by a transaction snapshot: entries are immutable per
    /// revision, so cloning the map shares them.
    pub fn snapshot(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            statistics: self.statistics.clone(),
            interner: Interner::default(),
        }
    }

    fn entry(&mut self, record: &Value) -> Arc<Indexed> {
        let id = field(record, "id").as_str().unwrap_or_default();
        let revision = field(record, "revision").as_i64().unwrap_or_default();
        if let Some(cached) = self.entries.get(id)
            && cached.revision == revision
        {
            return cached.clone();
        }
        let title = field(record, "title").as_str().unwrap_or_default();
        let topic = field(record, "topic").as_str().unwrap_or_default();
        let body = field(record, "body").as_str().unwrap_or_default();
        let headings = format!("{title} {topic}");
        // Supporting quotes can add terms, but repeating a body is not extra evidence.
        let quotes: Vec<&str> = field(record, "sources")
            .as_array()
            .map(|sources| {
                sources
                    .iter()
                    .filter_map(|s| s.get("quote").and_then(Value::as_str))
                    .filter(|quote| !body.contains(quote))
                    .collect()
            })
            .unwrap_or_default();
        let body = format!("{body} {}", quotes.join(" "));
        let mut merged: IndexMap<String, f64> = analyze(&headings)
            .into_iter()
            .map(|(term, weight)| (term, weight * 3.0))
            .collect();
        for (term, weight) in analyze(&body) {
            add(&mut merged, term, weight);
        }
        // Sum in first-seen order, as CPython does, before sorting for lookup.
        let length = merged.values().sum();
        let mut counts: Vec<(Arc<str>, f64)> = merged
            .into_iter()
            .map(|(term, weight)| (self.interner.intern(&term), weight))
            .collect();
        counts.sort_by(|a, b| a.0.cmp(&b.0));
        let counts = counts.into_boxed_slice();
        let indexed = Arc::new(Indexed {
            revision,
            counts,
            haystack: text::normalize(&format!("{headings} {body}")),
            length,
        });
        self.entries.insert(id.to_owned(), indexed.clone());
        indexed
    }
}

/// One ranked hit: its score, the record and the channels that matched.
pub struct Ranked<'a> {
    pub score: f64,
    pub record: &'a Value,
    pub channels: Vec<&'static str>,
}

pub struct Ranking<'a> {
    pub ranked: Vec<Ranked<'a>>,
    pub notice: Option<&'static str>,
    pub expansions: IndexMap<String, Vec<String>>,
}

pub struct RankOptions<'a> {
    pub mode: &'a str,
    pub selected: Option<&'a Value>,
    pub candidates: bool,
    pub protect: &'a str,
    pub context: bool,
}

impl Default for RankOptions<'_> {
    fn default() -> Self {
        Self {
            mode: "auto",
            selected: None,
            candidates: false,
            protect: "filter",
            context: false,
        }
    }
}

fn lowercase_word(term: &str) -> bool {
    (5..=32).contains(&term.len()) && term.bytes().all(|b| b.is_ascii_lowercase())
}

/// Every occurrence of `needle` bounded by non-word characters (`(?<!\w)…(?!\w)`).
fn bounded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(found) = haystack[start..].find(needle) {
        let at = start + found;
        let end = at + needle.len();
        let before = haystack[..at].chars().next_back();
        let after = haystack[end..].chars().next();
        if !before.is_some_and(text::is_word) && !after.is_some_and(text::is_word) {
            return true;
        }
        start = at + haystack[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// `rank()`: rank eligible records.
///
/// protect="filter" keeps explicit searches precise: every protected token
/// (hash, version, numbered identifier, error code) must occur. Automatic
/// recall and learning pass whole prompts or transcripts, where such tokens are
/// incidental, so protect="boost" only rewards records that contain them.
pub fn rank<'a>(
    records: impl Iterator<Item = &'a Value>,
    binding: &Value,
    query: &str,
    index: &mut SearchIndex,
    options: &RankOptions,
) -> Result<Ranking<'a>> {
    if !matches!(options.protect, "filter" | "boost") {
        return Err(Refusal::new("invalid", "Unknown protected-term policy"));
    }
    if !text::has_content(query) || query.len() > 8192 {
        return Err(Refusal::new(
            "invalid",
            "Search needs a nonempty query; use list for browsing",
        ));
    }
    if !matches!(options.mode, "auto" | "exact" | "deep") {
        return Err(Refusal::new("invalid", "Unknown retrieval mode"));
    }
    let selected = filters(options.selected)?;
    let analyzed = analyze(query);
    let symbols: Vec<String> = findall(&SYMBOL, query)
        .iter()
        .map(|s| text::normalize(s))
        .collect();
    let normalized = text::normalize(query);
    let query = text::strip(&normalized).to_owned();
    let mut permitted = Vec::new();
    for record in records {
        if eligible(record, binding, &selected, options.candidates)? {
            permitted.push(record);
        }
    }
    let mut protected: IndexSet<String> = IndexSet::new();
    for term in findall(&PROTECTED, &query).into_iter().chain(symbols) {
        protected.insert(term);
    }
    let required = options.protect == "filter" && !protected.is_empty();
    let entries: Vec<(&Value, Arc<Indexed>)> = permitted
        .iter()
        .map(|record| (*record, index.entry(record)))
        .collect();
    // Corpus statistics and typo vocabulary contain only authorized candidates.
    let mut signature: Vec<(&str, i64)> = permitted
        .iter()
        .map(|r| {
            (
                field(r, "id").as_str().unwrap_or_default(),
                field(r, "revision").as_i64().unwrap_or_default(),
            )
        })
        .collect();
    signature.sort();
    let mut hasher = DefaultHasher::new();
    signature.hash(&mut hasher);
    let signature = hasher.finish();
    let statistics = match index.statistics.get(&signature) {
        Some(cached) => cached.clone(),
        None => {
            let mut frequency: IndexMap<Arc<str>, usize> = IndexMap::new();
            for (_, indexed) in &entries {
                for (term, _) in indexed.counts.iter() {
                    *frequency.entry(term.clone()).or_insert(0) += 1;
                }
            }
            let mean =
                entries.iter().map(|(_, e)| e.length).sum::<f64>() / entries.len().max(1) as f64;
            let mut vocabulary: Vec<Arc<str>> = frequency
                .keys()
                .filter(|t| lowercase_word(t))
                .cloned()
                .collect();
            vocabulary.sort();
            vocabulary.truncate(8192);
            let computed = Arc::new(Statistics {
                frequency,
                mean,
                vocabulary,
            });
            if computed.frequency.len() <= 8192 {
                if index.statistics.len() >= 16 {
                    index.statistics.shift_remove_index(0);
                }
                index.statistics.insert(signature, computed.clone());
            }
            computed
        }
    };
    let mut expansions: IndexMap<String, Vec<String>> = IndexMap::new();
    if options.mode != "exact" && !required {
        let mut sorted: Vec<&String> = analyzed.keys().collect();
        sorted.sort();
        for term in sorted.into_iter().take(16) {
            if !statistics.frequency.contains_key(term.as_str()) && lowercase_word(term) {
                let matches: Vec<String> = statistics
                    .vocabulary
                    .iter()
                    .filter(|candidate| one_edit(term, candidate))
                    .take(4)
                    .map(|candidate| candidate.to_string())
                    .collect();
                if !matches.is_empty() {
                    expansions.insert(term.clone(), matches);
                }
            }
        }
    }
    let mut anchors: HashSet<String> = HashSet::new();
    let mut identities: HashSet<String> = HashSet::new();
    if options.context {
        if let Some(map) = binding.as_object() {
            identities = map
                .values()
                .filter_map(Value::as_str)
                .map(text::normalize)
                .collect();
        }
        let expanded: HashSet<&String> = expansions.values().flatten().collect();
        let subjects: HashSet<String> = analyzed
            .keys()
            .filter(|term| statistics.frequency.contains_key(term.as_str()))
            .chain(expanded)
            .filter(|term| !CONTEXT_STOP.contains(term.as_str()) && !identities.contains(*term))
            .cloned()
            .collect();
        // A project name shared by most notes is insufficient when the query
        // also names a specific subject. Statistics include authorized notes only.
        let half = (entries.len() as f64 / 2.0).max(2.0);
        let specific: HashSet<String> = subjects
            .iter()
            .filter(|term| {
                statistics
                    .frequency
                    .get(term.as_str())
                    .is_some_and(|f| (*f as f64) <= half)
            })
            .cloned()
            .collect();
        anchors = if specific.is_empty() {
            subjects
        } else {
            specific
        };
    }
    let count_entries = entries.len() as f64;
    let mut ranked = Vec::new();
    for (record, indexed) in &entries {
        let literal = indexed.haystack.contains(&query);
        if options.context
            && !anchors.iter().any(|anchor| indexed.has(anchor))
            && !(literal && !CONTEXT_STOP.contains(query.as_str()) && !identities.contains(&query))
        {
            continue;
        }
        let present = protected
            .iter()
            .filter(|term| bounded(&indexed.haystack, term))
            .count();
        if required && present < protected.len() {
            continue;
        }
        if options.mode == "exact" {
            if literal {
                ranked.push(Ranked {
                    score: 1.0,
                    record,
                    channels: vec!["exact"],
                });
            }
            continue;
        }
        let mut score = 0.0;
        let mut channels: Vec<&'static str> = Vec::new();
        for (term, _) in &analyzed {
            let Some(count) = indexed.count(term) else {
                continue;
            };
            let frequency = statistics.frequency[term.as_str()] as f64;
            let inverse = (1.0 + (count_entries - frequency + 0.5) / (frequency + 0.5)).ln();
            score += inverse * count * 2.2
                / (count + 1.2 * (0.25 + 0.75 * indexed.length / statistics.mean.max(1.0)));
            channels.push("lexical");
        }
        for choices in expansions.values() {
            if choices.iter().any(|choice| indexed.has(choice)) {
                score += 0.15;
                channels.push("typo");
            }
        }
        if literal {
            score += 4.0;
            channels.push("exact");
        }
        if present > 0 && !required {
            score += 1.5 * present as f64;
            channels.push("symbol");
        }
        if score != 0.0 {
            channels.sort();
            channels.dedup();
            ranked.push(Ranked {
                score,
                record,
                channels,
            });
        }
    }
    ranked.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                field(a.record, "id")
                    .as_str()
                    .cmp(&field(b.record, "id").as_str())
            })
    });
    let mut notice = if options.mode == "deep" {
        Some("semantic_unavailable")
    } else {
        None
    };
    if analyzed.is_empty() && ranked.is_empty() {
        notice = Some("unsupported_query");
    }
    Ok(Ranking {
        ranked,
        notice,
        expansions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camel_and_runs() {
        assert_eq!(camel_split("parseHTTPResponse"), "parse HTTP Response");
        assert_eq!(alnum_runs("a_b-c"), vec!["a", "b", "c"]);
        assert_eq!(words("foo.bar/baz x"), vec!["foo.bar/baz", "x"]);
    }

    #[test]
    fn protected_terms() {
        assert_eq!(
            findall(&PROTECTED, "see v1.2.3 and deadbeefdeadbeef00 and sess-12"),
            vec!["v1.2.3", "deadbeefdeadbeef00", "sess-12"]
        );
        assert_eq!(
            findall(&SYMBOL, "got ENOENT and MAX_SIZE but not E1"),
            vec!["ENOENT", "MAX_SIZE"]
        );
    }

    #[test]
    fn edits() {
        assert!(one_edit("memory", "memoty"));
        assert!(one_edit("memory", "memorys"));
        assert!(!one_edit("memory", "memory"));
        assert!(bounded("a foo b", "foo") && !bounded("afoo", "foo"));
    }
}
