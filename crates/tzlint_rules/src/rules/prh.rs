//! `prh` — terminology / 表記ゆれ checking with autofix, the tzlint counterpart of `prh`.
//!
//! `ja-prh` is kept as a backwards-compatible alias in the crate root and `resolve_rule_id`.
//!
//! Each configured **term** pairs an `expected` spelling with the disallowed spellings that should
//! become it. A spelling is either a **literal** (`pattern` / `patterns`, matched verbatim,
//! case-sensitively) or a **regex** (`regexPatterns`, or a `/source/flags` string in
//! `pattern`/`patterns`). `expected` doubles as the replacement: for a regex match it is a
//! *template* whose `$1`-style references expand to the pattern's capture groups. Every occurrence
//! in prose text is reported with a [`Fix`] that rewrites it, unless the term sets
//! `autofix: false` (diagnostic-only). A literal match already at the start of the expected form
//! (the `サーバ` inside an existing `サーバー`), and a regex match whose replacement equals the
//! matched text, are left alone — so the rule is idempotent and never doubles a suffix.
//!
//! Terms come **inline** from config `options.terms` (`{ expected, pattern?, patterns?,
//! regexPatterns?, allow?, wordBoundary?, regexpMustEmpty?, message?, autofix?, specs? }`); the
//! CLI also feeds terms parsed from external `prh` `.prh.yml` dictionaries (see
//! `tzlint_core::prh`). Regex matching uses a hybrid engine: standard patterns compile to
//! `regex` (worst-case `O(m*n)` matching, so ReDoS is impossible, with full Unicode support
//! including `\p{...}` properties), while patterns needing lookaround or backreferences fall back
//! to `fancy-regex` bounded by a backtrack step limit. Compilation and matching are non-panicking;
//! a pattern that cannot compile or exceeds the backtrack limit is skipped cleanly. It is a
//! language-neutral surface rule (no morphology).

use aho_corasick::AhoCorasick;
use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

use crate::MessageLocale;

/// The rule id.
pub const ID: &str = "prh";

/// Maximum number of backtracking steps the `fancy-regex` fallback may take while matching one
/// pattern against one text node. A pattern that exceeds it (e.g. a catastrophic-backtracking
/// expression) stops matching cleanly instead of hanging; it emits no diagnostics for that node.
const FANCY_BACKTRACK_LIMIT: usize = 100_000;

/// The JS regular-expression flags a `/source/flags` pattern may carry after the closing `/`.
/// Only `i` and `m` change matching; the rest are accepted so a real regex pattern is still
/// recognized, but have no effect. Mirroring `tzlint_core::prh::parse_prh_pattern_str` keeps the
/// classifier identical (the rules crate deliberately does not depend on `tzlint_core`).
const JS_REGEX_FLAGS: &str = "dgimsuvy";

/// A compiled `prh` regex pattern. Standard patterns use the linear-time `regex` engine; only
/// patterns requiring lookaround or backreferences take the bounded `fancy-regex` fallback.
enum CompiledRegex {
    /// Worst-case `O(m*n)` engine for standard patterns (full Unicode, including `\p{...}`).
    Linear(regex::Regex),
    /// Backtrack-bounded engine for lookaround and backreference patterns.
    Fancy(fancy_regex::Regex),
}

/// A parsed raw pattern string: a literal spelling or a `/source/flags` regex.
enum ParsedPattern {
    Literal(String),
    Regex {
        source: String,
        ignore_case: bool,
        multiline: bool,
    },
}

/// Proofdict's allow value that suppresses matches joined into a compound word by `-`/`_`.
const COMBINATION_WORD_ALLOW: &str = "{{COMBINATION_WORD}}";

/// One parsed `allow` entry: a literal substring/span, a regex span, or Proofdict's combination
/// word rule.
enum AllowMatcher {
    /// A literal string whose occurrences mark ranges where matches are ignored.
    Literal(String),
    /// A `/source/flags` regex whose matches mark ranges where matches are ignored.
    Regex(CompiledRegex),
    /// Ignore matches immediately adjacent to `-` or `_` (combination word semantics).
    CombinationWord,
}

/// One terminology entry: the preferred spelling and the spellings that should become it.
struct Term {
    /// The preferred spelling. For a regex match it is a replacement *template* (may carry
    /// `$1`-style capture references); for a literal match it is used verbatim.
    expected: String,
    /// Literal disallowed spellings, matched verbatim and case-sensitively.
    literals: Vec<String>,
    /// Regex disallowed spellings (prh `/source/flags`), compiled once at construction.
    regexes: Vec<CompiledRegex>,
    /// Patterns whose spans mark ranges where matches are ignored.
    allow: Vec<AllowMatcher>,
    /// Whether to enforce ASCII word boundaries around matches.
    word_boundary: bool,
    /// A replacement/capture template that must expand to empty for a regex match to apply.
    regexp_must_empty: Option<String>,
    /// A custom diagnostic message, when configured.
    message: Option<String>,
    /// Whether matches are reported with autofix edits.
    autofix: bool,
}

/// One literal pattern in the flattened pattern list searched by the Aho-Corasick automaton.
struct LiteralEntry {
    /// The disallowed spelling, matched verbatim and case-sensitively.
    pattern: String,
    /// Index into [`Prh::terms`] of the term that owns this pattern (for `expected`/fix).
    term_index: usize,
}

/// Maximum pattern count served by the stack-allocated per-pattern cursor array in `scan_literals`.
const LITERAL_STACK_CAP: usize = 64;

/// A regex pattern in `options.terms` that neither engine can compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternCompileIssue {
    /// The `expected` spelling of the term containing the pattern.
    pub expected: String,
    /// The regular-expression source that failed to compile.
    pub pattern: String,
}

/// A term spec whose `from` input did not rewrite to its declared `to` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecFailure {
    /// The `expected` spelling of the term containing the spec.
    pub expected: String,
    /// The spec's input text.
    pub from: String,
    /// The spec's expected output text.
    pub want: String,
    /// The actual output produced by running the term over `from`.
    pub got: String,
}

/// Flags configured 表記ゆれ / terminology patterns and rewrites them to the expected spelling.
pub struct Prh {
    meta: RuleMeta,
    locale: MessageLocale,
    terms: Vec<Term>,
    /// Non-empty, non-degenerate literal patterns across all terms, in term/pattern order.
    literals: Vec<LiteralEntry>,
    /// One automaton over every literal pattern, compiled once at construction.
    literal_ac: Option<AhoCorasick>,
}

impl Prh {
    /// Construct with no terms (a no-op until `options.terms` supplies some) and Japanese
    /// diagnostic messages.
    pub fn new() -> Self {
        Self::with_locale(MessageLocale::Ja)
    }

    /// Construct with no terms and diagnostics in `locale`.
    pub fn with_locale(locale: MessageLocale) -> Self {
        Prh {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT]),
            locale,
            terms: Vec::new(),
            literals: Vec::new(),
            literal_ac: None,
        }
    }

    /// Construct from config `options`: `terms` is an array of
    /// `{ expected, pattern?, patterns?, regexPatterns?, allow?, wordBoundary?, regexpMustEmpty?,
    /// message?, autofix?, specs? }`, where `expected` is the preferred spelling, `pattern`
    /// (string) / `patterns` (array) list literal spellings or `/source/flags` regexes, and
    /// `regexPatterns` lists `{ source, ignoreCase?, multiline? }` regular expressions. Entries
    /// without a string `expected` are skipped (unless `autofix` is `false`, in which case an
    /// absent/empty expected is accepted), and a regex that does not compile is dropped (both
    /// leniently).
    pub fn from_options(options: &Value) -> Self {
        Self::from_options_with_locale(options, MessageLocale::Ja)
    }

    /// Construct from config `options` with diagnostic messages in `locale`.
    pub fn from_options_with_locale(options: &Value, locale: MessageLocale) -> Self {
        let mut rule = Self::with_locale(locale);
        let Some(entries) = options.get("terms").and_then(Value::as_array) else {
            return rule;
        };
        for entry in entries {
            let raw_autofix = entry.get("autofix").and_then(Value::as_bool);
            let raw_expected = entry.get("expected").and_then(Value::as_str);
            let (expected, autofix) = match (raw_expected, raw_autofix) {
                (Some(expected), autofix) => (expected.to_string(), autofix.unwrap_or(true)),
                (None, Some(true)) => continue,
                (None, None | Some(false)) => (String::new(), false),
            };
            let mut literals: Vec<String> = Vec::new();
            let mut regexes: Vec<CompiledRegex> = Vec::new();
            if let Some(single) = entry.get("pattern").and_then(Value::as_str) {
                push_pattern_raw(single, &mut literals, &mut regexes);
            }
            if let Some(many) = entry.get("patterns").and_then(Value::as_array) {
                for raw in many.iter().filter_map(Value::as_str) {
                    push_pattern_raw(raw, &mut literals, &mut regexes);
                }
            }
            if let Some(items) = entry.get("regexPatterns").and_then(Value::as_array) {
                regexes.extend(items.iter().filter_map(compile_regex));
            }
            let allow = entry
                .get("allow")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(parse_allow_matcher)
                        .collect()
                })
                .unwrap_or_default();
            let word_boundary = entry
                .get("wordBoundary")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let regexp_must_empty = entry
                .get("regexpMustEmpty")
                .and_then(Value::as_str)
                .map(str::to_string);
            let message = entry
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string);
            rule.terms.push(Term {
                expected,
                literals,
                regexes,
                allow,
                word_boundary,
                regexp_must_empty,
                message,
                autofix,
            });
        }
        // Flatten every usable literal pattern into one multi-pattern automaton so each node is
        // scanned in a single pass regardless of how many terms are configured.
        let mut entries: Vec<LiteralEntry> = Vec::new();
        for (term_index, term) in rule.terms.iter().enumerate() {
            for pattern in &term.literals {
                // A pattern equal to the expected form is degenerate (and would loop when
                // autofixing); skip it when an expected spelling is configured, while keeping
                // diagnostic-only entries with an empty `expected` intact.
                if pattern.is_empty() || (!term.expected.is_empty() && *pattern == term.expected) {
                    continue;
                }
                entries.push(LiteralEntry {
                    pattern: pattern.clone(),
                    term_index,
                });
            }
        }
        if !entries.is_empty() {
            rule.literal_ac = AhoCorasick::new(entries.iter().map(|e| e.pattern.as_str())).ok();
        }
        rule.literals = entries;
        rule
    }

    /// Walk every literal match across all terms in one pass (Aho-Corasick, or a per-pattern
    /// fallback), invoking `on_match(term, start, end, pattern, replacement)` for the matches that
    /// survive the term's `allow`, `wordBoundary`, and idempotence filters.
    fn scan_literals(
        &self,
        text: &str,
        mut on_match: impl FnMut(&Term, usize, usize, &str, String),
    ) {
        if let Some(ac) = self.literal_ac.as_ref() {
            let mut stack_last_end = [0usize; LITERAL_STACK_CAP];
            let use_stack = self.literals.len() <= LITERAL_STACK_CAP;
            let mut heap_last_end: Vec<usize> = if use_stack {
                Vec::new()
            } else {
                vec![0usize; self.literals.len()]
            };

            for found in ac.find_overlapping_iter(text) {
                let pattern_id = found.pattern().as_usize();
                let Some(slot) = (if use_stack {
                    stack_last_end.get_mut(pattern_id)
                } else {
                    heap_last_end.get_mut(pattern_id)
                }) else {
                    continue;
                };
                if found.start() < *slot {
                    continue;
                }
                *slot = found.end();

                let Some(entry) = self.literals.get(pattern_id) else {
                    continue;
                };
                let Some(term) = self.terms.get(entry.term_index) else {
                    continue;
                };
                let pattern = entry.pattern.as_str();
                let off = found.start();
                let end = found.end();
                if !literal_match_allowed(term, text, pattern, off, end) {
                    continue;
                }
                on_match(term, off, end, pattern, term.expected.clone());
            }
        } else if !self.literals.is_empty() {
            // Total fallback if automaton construction ever failed on an extreme dictionary.
            for entry in &self.literals {
                let Some(term) = self.terms.get(entry.term_index) else {
                    continue;
                };
                let pattern = entry.pattern.as_str();
                let mut from = 0usize;
                while let Some(rel) = text.get(from..).and_then(|rest| rest.find(pattern)) {
                    let off = from + rel;
                    from = off + pattern.len();
                    if !literal_match_allowed(term, text, pattern, off, from) {
                        continue;
                    }
                    on_match(term, off, from, pattern, term.expected.clone());
                }
            }
        }
    }

    /// Run the configured terms over a plain text string and apply all non-overlapping autofix
    /// replacements once. Used by [`verify_term_specs`] (and testable directly).
    fn apply_text(&self, text: &str) -> String {
        let mut fixes: Vec<(usize, usize, String)> = Vec::new();
        self.scan_literals(text, |term, start, end, _matched, replacement| {
            if term.autofix {
                fixes.push((start, end, replacement));
            }
        });
        for term in &self.terms {
            if !term.autofix {
                continue;
            }
            scan_term_regexes(term, text, |start, end, _matched, replacement| {
                fixes.push((start, end, replacement));
            });
        }
        apply_non_overlapping(text, fixes)
    }
}

impl Default for Prh {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for Prh {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let base = node.span().start;
        let text = node.text();

        self.scan_literals(text, |term, start, end, matched, replacement| {
            let span = tzlint_ast::Span::new(
                base.saturating_add(start as u32),
                base.saturating_add(end as u32),
            );
            let msg = diagnostic_message(term, matched, &replacement, self.locale);
            if term.autofix {
                cx.report_with_fixes(span, msg, [Fix::replace(span, replacement)]);
            } else {
                cx.report(span, msg);
            }
        });

        for term in &self.terms {
            scan_term_regexes(term, text, |start, end, matched, replacement| {
                let span = tzlint_ast::Span::new(
                    base.saturating_add(start as u32),
                    base.saturating_add(end as u32),
                );
                let msg = diagnostic_message(term, matched, &replacement, self.locale);
                if term.autofix {
                    cx.report_with_fixes(span, msg, [Fix::replace(span, replacement)]);
                } else {
                    cx.report(span, msg);
                }
            });
        }
    }
}

/// Walk every regex match of `term` in `text`, invoking `on_match(start, end, matched, replacement)`
/// for the matches that survive the term's `allow`, `wordBoundary`, `regexpMustEmpty`, and
/// idempotence filters.
fn scan_term_regexes(
    term: &Term,
    text: &str,
    mut on_match: impl FnMut(usize, usize, &str, String),
) {
    // Regex patterns: each match's replacement is the `expected` template with its `$N`
    // capture references expanded. A zero-width match, or one whose replacement already equals
    // the matched text, is left alone (idempotent). A `fancy-regex` match that trips the
    // backtrack limit stops the scan of this pattern cleanly.
    for regex in &term.regexes {
        match regex {
            CompiledRegex::Linear(re) => {
                for caps in re.captures_iter(text) {
                    let Some(whole) = caps.get(0) else { continue };
                    if whole.start() == whole.end() {
                        continue;
                    }
                    let group = |n: usize| caps.get(n).map(|m| m.as_str());
                    let Some(replacement) = prepare_regex_match(
                        term,
                        text,
                        whole.start(),
                        whole.end(),
                        whole.as_str(),
                        group,
                    ) else {
                        continue;
                    };
                    on_match(whole.start(), whole.end(), whole.as_str(), replacement);
                }
            }
            CompiledRegex::Fancy(re) => {
                for result in re.captures_iter(text) {
                    let Ok(caps) = result else { break };
                    let Some(whole) = caps.get(0) else { continue };
                    if whole.start() == whole.end() {
                        continue;
                    }
                    let group = |n: usize| caps.get(n).map(|m| m.as_str());
                    let Some(replacement) = prepare_regex_match(
                        term,
                        text,
                        whole.start(),
                        whole.end(),
                        whole.as_str(),
                        group,
                    ) else {
                        continue;
                    };
                    on_match(whole.start(), whole.end(), whole.as_str(), replacement);
                }
            }
        }
    }
}

/// Whether a literal match passes the term's `allow`, `wordBoundary`, and idempotence filters.
fn literal_match_allowed(term: &Term, text: &str, pattern: &str, off: usize, end: usize) -> bool {
    if is_within_allow(text, off, end, &term.allow) {
        return false;
    }
    if term.word_boundary && violates_word_boundary(text, off, end) {
        return false;
    }
    !(!term.expected.is_empty() && is_already_expected(term, text, pattern, off))
}

/// Whether `off`'s literal match inside `text` lies within an existing occurrence of the term's
/// expected spelling (the idempotence guard for literal rewrites).
fn is_already_expected(term: &Term, text: &str, pattern: &str, off: usize) -> bool {
    is_already_expected_in(text, off, pattern, &term.expected)
}

/// Whether `off`'s match of `needle` inside `text` lies within an existing occurrence of
/// `expected`: every occurrence of `needle` in `expected` is checked as a possible offset into
/// `text`, which must then start with `expected`.
fn is_already_expected_in(text: &str, off: usize, needle: &str, expected: &str) -> bool {
    if needle.is_empty() || expected.is_empty() {
        return false;
    }
    let mut idx = 0usize;
    while idx < expected.len() {
        let Some(tail) = expected.get(idx..) else {
            break;
        };
        let Some(rel) = tail.find(needle) else {
            break;
        };
        let pos = idx + rel;
        if let Some(start) = off.checked_sub(pos)
            && text
                .get(start..)
                .is_some_and(|rest| rest.starts_with(expected))
        {
            return true;
        }
        let Some(next) = expected.get(pos..).and_then(|s| s.chars().next()) else {
            break;
        };
        idx = pos + next.len_utf8();
    }
    false
}

/// Whether the byte range `start..end` is suppressed by any `allow` matcher in `text`.
fn is_within_allow(text: &str, start: usize, end: usize, allow: &[AllowMatcher]) -> bool {
    allow.iter().any(|matcher| match matcher {
        AllowMatcher::Literal(allowed) => is_within_literal_allow(text, start, end, allowed),
        AllowMatcher::Regex(regex) => regex_allow_overlaps(regex, text, start, end),
        AllowMatcher::CombinationWord => is_combination_word(text, start, end),
    })
}

/// Whether the byte range `start..end` lies inside an occurrence of a literal `allow` string.
fn is_within_literal_allow(text: &str, start: usize, end: usize, allowed: &str) -> bool {
    if allowed.is_empty() {
        return false;
    }
    let mut from = 0usize;
    while let Some(rel) = text.get(from..).and_then(|rest| rest.find(allowed)) {
        let p = from + rel;
        let q = p + allowed.len();
        if start >= p && end <= q {
            return true;
        }
        let step = text
            .get(p..)
            .and_then(|s| s.chars().next())
            .map_or(1, char::len_utf8);
        from = p + step;
    }
    false
}

/// Whether any non-empty match of an `allow` regex covers or overlaps the byte range `start..end`.
fn regex_allow_overlaps(regex: &CompiledRegex, text: &str, start: usize, end: usize) -> bool {
    match regex {
        CompiledRegex::Linear(re) => re
            .captures_iter(text)
            .filter_map(|caps| caps.get(0))
            .any(|m| m.start() < m.end() && m.start() < end && start < m.end()),
        CompiledRegex::Fancy(re) => {
            for result in re.captures_iter(text) {
                let Ok(caps) = result else { break };
                if let Some(m) = caps.get(0)
                    && m.start() < m.end()
                    && m.start() < end
                    && start < m.end()
                {
                    return true;
                }
            }
            false
        }
    }
}

/// Proofdict combination-word semantics: a match directly adjacent to `-` or `_` is part of a
/// compound word and is ignored (e.g. `node-webkit`, `webkit-transform`, `my_webkit`).
fn is_combination_word(text: &str, start: usize, end: usize) -> bool {
    let prev = text.get(..start).and_then(|s| s.chars().next_back());
    let next = text.get(end..).and_then(|s| s.chars().next());
    matches!(prev, Some('-' | '_')) || matches!(next, Some('-' | '_'))
}

/// Whether a match at `start..end` violates ASCII word boundaries: if the match begins (ends)
/// with an ASCII alphanumeric/`_` character and the adjacent character in `text` is also one,
/// the match is rejected. Non-ASCII neighbors (e.g. Japanese adjacent to an ASCII word) never
/// trigger a boundary violation.
fn violates_word_boundary(text: &str, start: usize, end: usize) -> bool {
    let matched = text.get(start..end).unwrap_or("");
    if matched.chars().next().is_some_and(is_ascii_word_char)
        && text
            .get(..start)
            .and_then(|prefix| prefix.chars().next_back())
            .is_some_and(is_ascii_word_char)
    {
        return true;
    }
    if matched.chars().next_back().is_some_and(is_ascii_word_char)
        && text
            .get(end..)
            .and_then(|suffix| suffix.chars().next())
            .is_some_and(is_ascii_word_char)
    {
        return true;
    }
    false
}

/// ASCII word character for `wordBoundary`: ASCII alphanumeric or underscore.
fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Apply a term's regex-match filters (`allow`, `wordBoundary`, `regexpMustEmpty`) and expand the
/// replacement template; returns `None` if the match should be skipped.
fn prepare_regex_match<'a>(
    term: &Term,
    text: &str,
    start: usize,
    end: usize,
    whole_text: &str,
    group: impl Fn(usize) -> Option<&'a str>,
) -> Option<String> {
    if is_within_allow(text, start, end, &term.allow) {
        return None;
    }
    if term.word_boundary && violates_word_boundary(text, start, end) {
        return None;
    }
    if let Some(template) = &term.regexp_must_empty
        && !expand_template(template, &group).is_empty()
    {
        return None;
    }
    let replacement = expand_template(&term.expected, &group);
    if !term.expected.is_empty()
        && !replacement.is_empty()
        && is_already_expected_in(text, start, whole_text, &replacement)
    {
        return None;
    }
    Some(replacement)
}

/// Parse one raw `allow` string into an [`AllowMatcher`].
fn parse_allow_matcher(raw: &str) -> AllowMatcher {
    if raw == COMBINATION_WORD_ALLOW {
        return AllowMatcher::CombinationWord;
    }
    if let Some(ParsedPattern::Regex {
        source,
        ignore_case,
        multiline,
    }) = parse_regex_literal(raw)
        && let Some(compiled) = compile_regex_source(&source, ignore_case, multiline)
    {
        return AllowMatcher::Regex(compiled);
    }
    AllowMatcher::Literal(raw.to_string())
}

/// Parse and classify one raw `pattern`/`patterns` string.
fn push_pattern_raw(raw: &str, literals: &mut Vec<String>, regexes: &mut Vec<CompiledRegex>) {
    match classify_pattern_str(raw) {
        Some(ParsedPattern::Literal(literal)) => literals.push(literal),
        Some(ParsedPattern::Regex {
            source,
            ignore_case,
            multiline,
        }) => {
            if let Some(compiled) = compile_regex_source(&source, ignore_case, multiline) {
                regexes.push(compiled);
            }
        }
        None => {}
    }
}

/// Classify a raw pattern string as `/source/flags` regex or literal, or `None` for empty.
/// Mirrors `tzlint_core::prh::parse_prh_pattern_str`.
fn classify_pattern_str(raw: &str) -> Option<ParsedPattern> {
    if let Some(regex) = parse_regex_literal(raw) {
        return Some(regex);
    }
    if raw.is_empty() {
        return None;
    }
    Some(ParsedPattern::Literal(raw.to_string()))
}

/// Recognize a `/source/flags` JS-style regex literal; `None` falls back to a literal.
fn parse_regex_literal(raw: &str) -> Option<ParsedPattern> {
    let rest = raw.strip_prefix('/')?;
    let close = rest.rfind('/')?;
    let source = rest.get(..close)?;
    let flags = rest.get(close + 1..)?;
    if source.is_empty() {
        return None;
    }
    if !flags.chars().all(|c| JS_REGEX_FLAGS.contains(c)) {
        return None;
    }
    Some(ParsedPattern::Regex {
        source: source.to_string(),
        ignore_case: flags.contains('i'),
        multiline: flags.contains('m'),
    })
}

/// Compile one `regexPatterns` entry (`{ source, ignoreCase?, multiline? }`) into a
/// [`CompiledRegex`], or `None` when it has no non-empty string `source` or neither engine can
/// compile the source. Standard patterns take the linear-time `regex` fast path; patterns it
/// rejects (lookaround, backreferences) fall back to backtrack-bounded `fancy-regex`. Skipping an
/// uncompilable pattern keeps the rest of the dictionary working — best-effort prh migration.
fn compile_regex(item: &Value) -> Option<CompiledRegex> {
    let source = item.get("source").and_then(Value::as_str)?;
    if source.is_empty() {
        return None;
    }
    let ignore_case = item
        .get("ignoreCase")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let multiline = item
        .get("multiline")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    compile_regex_source(source, ignore_case, multiline)
}

/// Build the inline-flag-prefixed regex pattern text.
fn regex_pattern_string(source: &str, ignore_case: bool, multiline: bool) -> String {
    // Both engines honor the `(?i)` / `(?m)` inline flag group at the start of a pattern.
    let mut pattern = String::new();
    if ignore_case || multiline {
        pattern.push_str("(?");
        if ignore_case {
            pattern.push('i');
        }
        if multiline {
            pattern.push('m');
        }
        pattern.push(')');
    }
    pattern.push_str(source);
    pattern
}

/// Compile a regex source with the shared hybrid engine selection.
fn compile_regex_source(source: &str, ignore_case: bool, multiline: bool) -> Option<CompiledRegex> {
    if source.is_empty() {
        return None;
    }
    let normalized = normalize_js_regex(source);
    let pattern = regex_pattern_string(&normalized, ignore_case, multiline);
    if let Ok(re) = regex::Regex::new(&pattern) {
        return Some(CompiledRegex::Linear(re));
    }
    let fancy_normalized = normalize_js_regex_for_fancy(source);
    let fancy_pattern = regex_pattern_string(&fancy_normalized, ignore_case, multiline);
    fancy_regex::RegexBuilder::new(&fancy_pattern)
        .backtrack_limit(FANCY_BACKTRACK_LIMIT)
        .build()
        .ok()
        .map(CompiledRegex::Fancy)
}

/// Whether a regex source compiles on at least one of the two engines.
fn regex_compiles(source: &str, ignore_case: bool, multiline: bool) -> bool {
    let normalized = normalize_js_regex(source);
    let pattern = regex_pattern_string(&normalized, ignore_case, multiline);
    if regex::Regex::new(&pattern).is_ok() {
        return true;
    }
    let fancy_normalized = normalize_js_regex_for_fancy(source);
    let fancy_pattern = regex_pattern_string(&fancy_normalized, ignore_case, multiline);
    fancy_regex::RegexBuilder::new(&fancy_pattern)
        .backtrack_limit(FANCY_BACKTRACK_LIMIT)
        .build()
        .is_ok()
}

/// Normalize JavaScript-specific regex syntax that Rust regex engines do not understand.
///
/// Specifically:
/// - UTF-16 surrogate-pair character classes such as `[\uD840-\uD87F][\uDC00-\uDFFF]` become
///   Rust Unicode scalar ranges (`[\u{20000}-\u{2FFFF}]`), including partial low-surrogate ranges.
/// - Escaped forward slashes (`\/`) become plain `/` without altering an escaped backslash (`\\/`).
/// - Unescaped ASCII word boundaries `\b` / `\B` outside character classes become
///   `(?-u:\b)` / `(?-u:\B)`, matching JavaScript's ASCII-only `[A-Za-z0-9_]` boundaries.
#[must_use]
pub fn normalize_js_regex(source: &str) -> String {
    normalize_js_regex_with_boundary_style(source, BoundaryStyle::InlineFlag)
}

/// Normalize for `fancy-regex`, which does not accept the `(?-u:\b)` inline-flag form, using
/// equivalent ASCII lookarounds for JavaScript word boundaries instead.
fn normalize_js_regex_for_fancy(source: &str) -> String {
    normalize_js_regex_with_boundary_style(source, BoundaryStyle::AsciiLookaround)
}

/// How unescaped JS ASCII word boundaries are rendered in the normalized pattern.
#[derive(Clone, Copy)]
enum BoundaryStyle {
    /// `(?-u:\b)` / `(?-u:\B)` (accepted by the `regex` crate).
    InlineFlag,
    /// Zero-width ASCII lookarounds (accepted by `fancy-regex`).
    AsciiLookaround,
}

fn normalize_js_regex_with_boundary_style(source: &str, boundary_style: BoundaryStyle) -> String {
    let unescaped = unescape_js_slashes(source);
    let chars: Vec<char> = unescaped.chars().collect();
    let mut out = String::with_capacity(unescaped.len());
    let mut i = 0usize;
    let mut in_char_class = false;
    while let Some(&c) = chars.get(i) {
        if c == '\\' {
            match chars.get(i + 1).copied() {
                Some('\\') => {
                    out.push('\\');
                    out.push('\\');
                    i += 2;
                    continue;
                }
                Some('u') => {
                    if let Some((rewritten, end)) = rewrite_bare_high_with_low_class(&chars, i) {
                        out.push_str(&rewritten);
                        i = end;
                        continue;
                    }
                    if let Some((scalar, end)) = parse_bare_surrogate_pair(&chars, i) {
                        out.push_str(&format!("\\u{{{scalar:X}}}"));
                        i = end;
                        continue;
                    }
                    out.push('\\');
                    out.push('u');
                    i += 2;
                    continue;
                }
                Some(next) => {
                    if !in_char_class && matches!(next, 'b' | 'B') {
                        push_js_word_boundary(&mut out, next == 'b', boundary_style);
                    } else {
                        out.push('\\');
                        out.push(next);
                    }
                    i += 2;
                    continue;
                }
                None => {
                    out.push('\\');
                    i += 1;
                    continue;
                }
            }
        }
        if c == '[' && !in_char_class {
            if let Some((rewritten, end)) = rewrite_surrogate_class_pair(&chars, i) {
                out.push_str(&rewritten);
                i = end;
                continue;
            }
            if let Some((rewritten, end)) = rewrite_high_class_with_bare_low(&chars, i) {
                out.push_str(&rewritten);
                i = end;
                continue;
            }
            in_char_class = true;
        } else if c == ']' {
            in_char_class = false;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Append the rendering of JS `\b` (`is_boundary`) or `\B` in the chosen boundary style.
fn push_js_word_boundary(out: &mut String, is_boundary: bool, style: BoundaryStyle) {
    const WORD: &str = "[A-Za-z0-9_]";
    match style {
        BoundaryStyle::InlineFlag => out.push_str(if is_boundary {
            "(?-u:\\b)"
        } else {
            "(?-u:\\B)"
        }),
        BoundaryStyle::AsciiLookaround => {
            if is_boundary {
                out.push_str("(?:(?<!");
                out.push_str(WORD);
                out.push_str(")(?=");
                out.push_str(WORD);
                out.push_str(")|(?<=");
                out.push_str(WORD);
                out.push_str(")(?!");
                out.push_str(WORD);
                out.push_str("))");
            } else {
                out.push_str("(?:(?<=");
                out.push_str(WORD);
                out.push_str(")(?=");
                out.push_str(WORD);
                out.push_str(")|(?<!");
                out.push_str(WORD);
                out.push_str(")(?!");
                out.push_str(WORD);
                out.push_str("))");
            }
        }
    }
}

/// Unescape JS `\/` to `/`, leaving `\\/` (an escaped backslash followed by a slash) untouched.
fn unescape_js_slashes(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('/') => {
                chars.next();
                out.push('/');
            }
            Some('\\') => {
                chars.next();
                out.push('\\');
                out.push('\\');
            }
            _ => out.push('\\'),
        }
    }
    out
}

/// Parse a four-hex-digit escape body starting at `start` (after `\u`).
fn parse_hex4(chars: &[char], start: usize) -> Option<u32> {
    let mut value = 0u32;
    for offset in 0..4 {
        let digit = chars.get(start + offset)?.to_digit(16)?;
        value = value * 16 + digit;
    }
    Some(value)
}

/// Whether a surrogate-pair expression ending at `end` is immediately followed by a regex
/// quantifier (`*`, `+`, `?`, `{`).
///
/// In JavaScript regexes without `/u`, a quantifier attached directly to the trailing low
/// surrogate applies only to the low surrogate, not to the whole surrogate pair; rewriting the
/// pair to one scalar would change the quantifier's target.
fn has_following_quantifier(chars: &[char], end: usize) -> bool {
    matches!(chars.get(end), Some('*' | '+' | '?' | '{'))
}

/// Rewrite a bare high surrogate followed by a low-surrogate character class
/// (`\uD83D[\uDE00-\uDE4F]`) into a Rust Unicode scalar range.
fn rewrite_bare_high_with_low_class(chars: &[char], start: usize) -> Option<(String, usize)> {
    if chars.get(start) != Some(&'\\') || chars.get(start + 1) != Some(&'u') {
        return None;
    }
    let high = parse_hex4(chars, start + 2)?;
    if !(0xD800..=0xDBFF).contains(&high) {
        return None;
    }
    let ((l_start, l_end), end) = parse_surrogate_class(chars, start + 6)?;
    if !(0xDC00..=0xDFFF).contains(&l_start)
        || !(0xDC00..=0xDFFF).contains(&l_end)
        || l_start > l_end
        || has_following_quantifier(chars, end)
    {
        return None;
    }
    let range_start = 0x10000 + ((high - 0xD800) << 10) + (l_start - 0xDC00);
    let range_end = 0x10000 + ((high - 0xD800) << 10) + (l_end - 0xDC00);
    let rewritten = if range_start == range_end {
        format!("\\u{{{range_start:X}}}")
    } else {
        format!("[\\u{{{range_start:X}}}-\\u{{{range_end:X}}}]")
    };
    Some((rewritten, end))
}

/// Parse a bare `\uD840\uDC00` surrogate pair at `start` into one Unicode scalar.
fn parse_bare_surrogate_pair(chars: &[char], start: usize) -> Option<(u32, usize)> {
    if chars.get(start) != Some(&'\\') || chars.get(start + 1) != Some(&'u') {
        return None;
    }
    let high = parse_hex4(chars, start + 2)?;
    if !(0xD800..=0xDBFF).contains(&high) {
        return None;
    }
    let low_start = start + 6;
    if chars.get(low_start) != Some(&'\\') || chars.get(low_start + 1) != Some(&'u') {
        return None;
    }
    let low = parse_hex4(chars, low_start + 2)?;
    if !(0xDC00..=0xDFFF).contains(&low) {
        return None;
    }
    let end = low_start + 6;
    if has_following_quantifier(chars, end) {
        return None;
    }
    let scalar = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
    Some((scalar, end))
}

/// Parse one bracketed surrogate class `[\uHHHH]` / `[\uHHHH-\uLLLL]` starting at `start`.
fn parse_surrogate_class(chars: &[char], start: usize) -> Option<((u32, u32), usize)> {
    if chars.get(start) != Some(&'[') {
        return None;
    }
    let mut cursor = start + 1;
    if chars.get(cursor) != Some(&'\\') || chars.get(cursor + 1) != Some(&'u') {
        return None;
    }
    cursor += 2;
    let first = parse_hex4(chars, cursor)?;
    cursor += 4;
    let last = if chars.get(cursor) == Some(&'-') {
        cursor += 1;
        if chars.get(cursor) != Some(&'\\') || chars.get(cursor + 1) != Some(&'u') {
            return None;
        }
        cursor += 2;
        let second = parse_hex4(chars, cursor)?;
        cursor += 4;
        second
    } else {
        first
    };
    if chars.get(cursor) != Some(&']') {
        return None;
    }
    Some(((first, last), cursor + 1))
}

/// Rewrite an adjacent high-surrogate class + low-surrogate class pair into a Rust scalar range.
fn rewrite_surrogate_class_pair(chars: &[char], start: usize) -> Option<(String, usize)> {
    let ((h_start, h_end), high_end) = parse_surrogate_class(chars, start)?;
    if !(0xD800..=0xDBFF).contains(&h_start)
        || !(0xD800..=0xDBFF).contains(&h_end)
        || h_start > h_end
    {
        return None;
    }
    let ((l_start, l_end), low_end) = parse_surrogate_class(chars, high_end)?;
    if !(0xDC00..=0xDFFF).contains(&l_start)
        || !(0xDC00..=0xDFFF).contains(&l_end)
        || l_start > l_end
        || has_following_quantifier(chars, low_end)
    {
        return None;
    }
    if l_start == 0xDC00 && l_end == 0xDFFF {
        let range_start = 0x10000 + ((h_start - 0xD800) << 10);
        let range_end = 0x10000 + ((h_end - 0xD800) << 10) + 0x3FF;
        return Some((
            format!("[\\u{{{range_start:X}}}-\\u{{{range_end:X}}}]"),
            low_end,
        ));
    }
    if h_end - h_start >= 64 {
        return None;
    }
    let mut alternatives = String::new();
    for high in h_start..=h_end {
        let range_start = 0x10000 + ((high - 0xD800) << 10) + (l_start - 0xDC00);
        let range_end = 0x10000 + ((high - 0xD800) << 10) + (l_end - 0xDC00);
        if !alternatives.is_empty() {
            alternatives.push('|');
        }
        alternatives.push_str(&format!("[\\u{{{range_start:X}}}-\\u{{{range_end:X}}}]"));
    }
    Some((format!("(?:{alternatives})"), low_end))
}

/// Rewrite a high-surrogate character class followed by a bare low surrogate
/// (`[\uD840-\uD87F]\uDC00`) into alternated Rust Unicode scalars.
fn rewrite_high_class_with_bare_low(chars: &[char], start: usize) -> Option<(String, usize)> {
    let ((h_start, h_end), high_end) = parse_surrogate_class(chars, start)?;
    if !(0xD800..=0xDBFF).contains(&h_start)
        || !(0xD800..=0xDBFF).contains(&h_end)
        || h_start > h_end
    {
        return None;
    }
    if chars.get(high_end) != Some(&'\\') || chars.get(high_end + 1) != Some(&'u') {
        return None;
    }
    let low = parse_hex4(chars, high_end + 2)?;
    if !(0xDC00..=0xDFFF).contains(&low) {
        return None;
    }
    let end = high_end + 6;
    if has_following_quantifier(chars, end) {
        return None;
    }
    if h_start == h_end {
        let scalar = 0x10000 + ((h_start - 0xD800) << 10) + (low - 0xDC00);
        return Some((format!("\\u{{{scalar:X}}}"), end));
    }
    if h_end - h_start >= 64 {
        return None;
    }
    let mut alternatives = String::new();
    for high in h_start..=h_end {
        let scalar = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
        if !alternatives.is_empty() {
            alternatives.push('|');
        }
        alternatives.push_str(&format!("\\u{{{scalar:X}}}"));
    }
    Some((format!("(?:{alternatives})"), end))
}

/// Validate every regex pattern in `options.terms` — from `regexPatterns` or `/source/flags` in
/// `pattern`/`patterns` — returning one [`PatternCompileIssue`] for each that fails to compile on
/// both `regex` and `fancy-regex`.
#[must_use]
pub fn validate_term_options(options: &Value) -> Vec<PatternCompileIssue> {
    let mut issues = Vec::new();
    let Some(entries) = options.get("terms").and_then(Value::as_array) else {
        return issues;
    };
    for entry in entries {
        let expected = entry
            .get("expected")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(single) = entry.get("pattern").and_then(Value::as_str) {
            check_raw_pattern(&mut issues, expected, single);
        }
        if let Some(many) = entry.get("patterns").and_then(Value::as_array) {
            for raw in many.iter().filter_map(Value::as_str) {
                check_raw_pattern(&mut issues, expected, raw);
            }
        }
        if let Some(items) = entry.get("regexPatterns").and_then(Value::as_array) {
            for item in items {
                let Some(source) = item.get("source").and_then(Value::as_str) else {
                    continue;
                };
                let ignore_case = item
                    .get("ignoreCase")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let multiline = item
                    .get("multiline")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !regex_compiles(source, ignore_case, multiline) {
                    issues.push(PatternCompileIssue {
                        expected: expected.to_string(),
                        pattern: source.to_string(),
                    });
                }
            }
        }
    }
    issues
}

/// Record an issue for a `/source/flags` string that compiles on neither engine.
fn check_raw_pattern(issues: &mut Vec<PatternCompileIssue>, expected: &str, raw: &str) {
    if let Some(ParsedPattern::Regex {
        source,
        ignore_case,
        multiline,
    }) = classify_pattern_str(raw)
        && !regex_compiles(&source, ignore_case, multiline)
    {
        issues.push(PatternCompileIssue {
            expected: expected.to_string(),
            pattern: source,
        });
    }
}

/// Verify each term's `specs`: run that term's rule over each spec's `from`, apply its
/// non-overlapping fixes once to produce `got`, and record a [`SpecFailure`] whenever
/// `got != to`.
#[must_use]
pub fn verify_term_specs(options: &Value) -> Vec<SpecFailure> {
    let mut failures = Vec::new();
    let Some(entries) = options.get("terms").and_then(Value::as_array) else {
        return failures;
    };
    for entry in entries {
        let Some(specs) = entry.get("specs").and_then(Value::as_array) else {
            continue;
        };
        if specs.is_empty() {
            continue;
        }
        let expected = entry
            .get("expected")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let single = serde_json::json!({ "terms": [entry.clone()] });
        let rule = Prh::from_options(&single);
        for spec in specs {
            let (Some(from), Some(to)) = (
                spec.get("from").and_then(Value::as_str),
                spec.get("to").and_then(Value::as_str),
            ) else {
                continue;
            };
            let got = rule.apply_text(from);
            if got != to {
                failures.push(SpecFailure {
                    expected: expected.clone(),
                    from: from.to_string(),
                    want: to.to_string(),
                    got,
                });
            }
        }
    }
    failures
}

/// Apply non-overlapping fixes to `text` in one left-to-right pass: sorted by start ascending,
/// end descending, then replacement; overlapping fixes are skipped.
fn apply_non_overlapping(text: &str, mut fixes: Vec<(usize, usize, String)>) -> String {
    fixes.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (start, end, replacement) in fixes {
        if end < start || end > text.len() || start < cursor {
            continue;
        }
        let (Some(gap), Some(_)) = (text.get(cursor..start), text.get(start..end)) else {
            continue;
        };
        output.push_str(gap);
        output.push_str(&replacement);
        cursor = end;
    }
    if let Some(tail) = text.get(cursor..) {
        output.push_str(tail);
    }
    output
}

/// Expand a prh replacement template against a regex match: `$0`..`$N` and `${N}` are replaced by
/// the corresponding capture group (an absent group expands to empty), `$$` is a literal `$`, and
/// any other `$`-sequence is kept verbatim. `group` looks up a capture by index for either regex
/// engine, so both share the same expansion logic.
fn expand_template<'a>(template: &str, group: impl Fn(usize) -> Option<&'a str>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => {
                chars.next();
                out.push('$');
            }
            Some('{') => {
                chars.next();
                let mut digits = String::new();
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    if let Some(d) = chars.next() {
                        digits.push(d);
                    }
                }
                let closed = chars.peek() == Some(&'}');
                if closed {
                    chars.next();
                }
                match (closed, digits.parse::<usize>()) {
                    (true, Ok(n)) => push_group(&mut out, &group, n),
                    _ => {
                        // Malformed `${…}`: keep the consumed text verbatim.
                        out.push('$');
                        out.push('{');
                        out.push_str(&digits);
                        if closed {
                            out.push('}');
                        }
                    }
                }
            }
            Some(d) if d.is_ascii_digit() => {
                let mut digits = String::new();
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    if let Some(d) = chars.next() {
                        digits.push(d);
                    }
                }
                match digits.parse::<usize>() {
                    Ok(n) => push_group(&mut out, &group, n),
                    Err(_) => {
                        out.push('$');
                        out.push_str(&digits);
                    }
                }
            }
            _ => out.push('$'),
        }
    }
    out
}

/// Append capture group `n` (the whole match for `0`) to `out`, or nothing when it did not match.
fn push_group<'a>(out: &mut String, group: &impl Fn(usize) -> Option<&'a str>, n: usize) {
    if let Some(text) = group(n) {
        out.push_str(text);
    }
}

/// The localized diagnostic for a terminology hit.
fn message(pattern: &str, expected: &str, locale: MessageLocale) -> String {
    match locale {
        MessageLocale::Ja => {
            format!("表記ゆれ: 「{pattern}」は「{expected}」に統一してください。")
        }
        MessageLocale::En => {
            format!("Terminology: use \"{expected}\" instead of \"{pattern}\".")
        }
    }
}

/// The localized diagnostic for a prohibited expression (a diagnostic-only entry with an empty
/// expected spelling).
fn prohibited_message(matched: &str, locale: MessageLocale) -> String {
    match locale {
        MessageLocale::Ja => format!("禁止表現: 「{matched}」は使用しないでください。"),
        MessageLocale::En => format!("Prohibited expression: avoid using \"{matched}\"."),
    }
}

/// The diagnostic text for a term match: a custom message when configured (verbatim in every
/// locale), a prohibited-phrase message for diagnostic-only entries with an empty expected
/// spelling, otherwise the standard terminology message.
fn diagnostic_message(
    term: &Term,
    matched: &str,
    replacement: &str,
    locale: MessageLocale,
) -> String {
    if let Some(message) = &term.message
        && !message.trim().is_empty()
    {
        return message.clone();
    }
    if term.expected.is_empty() && !term.autofix {
        prohibited_message(matched, locale)
    } else {
        message(matched, replacement, locale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_rule;
    use crate::test_support::diagnose;
    use serde_json::json;

    fn rule_with(terms: Value) -> Prh {
        Prh::from_options(&json!({ "terms": terms }))
    }

    #[test]
    fn rewrites_a_disallowed_spelling() {
        let rule = rule_with(json!([{ "expected": "JavaScript", "patterns": ["Javascript"] }]));
        let src = "I love Javascript.\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        let d = &diags[0];
        assert_eq!(
            &src[d.span.start as usize..d.span.end as usize],
            "Javascript"
        );
        assert_eq!(d.fixes.len(), 1);
        assert_eq!(d.fixes[0].replacement, "JavaScript");
        assert!(d.message.contains("JavaScript"), "{}", d.message);
    }

    #[test]
    fn the_expected_spelling_is_not_flagged() {
        // The text already uses the expected spelling → no diagnostic.
        let rule = rule_with(json!([{ "expected": "JavaScript", "patterns": ["Javascript"] }]));
        assert!(diagnose(&rule, "I love JavaScript.\n").is_empty());
    }

    #[test]
    fn a_pattern_that_is_a_prefix_of_expected_is_idempotent() {
        // サーバ → サーバー, but the サーバ inside an existing サーバー must NOT be flagged (no doubling).
        let rule = rule_with(json!([{ "expected": "サーバー", "patterns": ["サーバ"] }]));
        assert!(
            diagnose(&rule, "このサーバーは速い。\n").is_empty(),
            "already expected"
        );
        // A bare サーバ (no ー) IS flagged and fixed to サーバー.
        let diags = diagnose(&rule, "このサーバが遅い。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "サーバー");
    }

    #[test]
    fn pattern_contained_in_expected_is_idempotent() {
        let rule = rule_with(json!([{ "expected": "XJavaScript", "pattern": "JavaScript" }]));
        assert!(diagnose(&rule, "XJavaScript\n").is_empty());
        let rule = rule_with(json!([{ "expected": "aJavaScriptb", "pattern": "JavaScript" }]));
        assert!(diagnose(&rule, "aJavaScriptb\n").is_empty());
    }

    #[test]
    fn multiple_occurrences_each_flag() {
        let rule = rule_with(json!([{ "expected": "JavaScript", "patterns": ["Javascript"] }]));
        let diags = diagnose(&rule, "Javascript and Javascript.\n");
        assert_eq!(diags.len(), 2, "{diags:?}");
    }

    #[test]
    fn a_single_pattern_string_is_accepted() {
        // The `pattern` (singular string) form works alongside `patterns`.
        let rule = Prh::from_options(&json!({
            "terms": [{ "expected": "全角", "pattern": "ぜんかく" }]
        }));
        let diags = diagnose(&rule, "これはぜんかくです。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "全角");
    }

    #[test]
    fn no_terms_configured_is_a_no_op() {
        assert!(diagnose(&Prh::new(), "Javascript everywhere.\n").is_empty());
    }

    #[test]
    fn diagnostic_messages_are_localized_without_changing_the_ja_default() {
        let options = json!({
            "terms": [
                { "expected": "JavaScript", "patterns": ["Javascript"] },
                { "patterns": ["TODO"], "autofix": false }
            ]
        });

        let ja = Prh::from_options(&options);
        let ja_diags = diagnose(&ja, "Javascript TODO\n");
        assert_eq!(ja_diags.len(), 2, "{ja_diags:?}");
        assert_eq!(
            ja_diags[0].message,
            "表記ゆれ: 「Javascript」は「JavaScript」に統一してください。"
        );
        assert_eq!(
            ja_diags[1].message,
            "禁止表現: 「TODO」は使用しないでください。"
        );

        let en = Prh::from_options_with_locale(&options, MessageLocale::En);
        let en_diags = diagnose(&en, "Javascript TODO\n");
        assert_eq!(en_diags.len(), 2, "{en_diags:?}");
        assert_eq!(
            en_diags[0].message,
            "Terminology: use \"JavaScript\" instead of \"Javascript\"."
        );
        assert_eq!(
            en_diags[1].message,
            "Prohibited expression: avoid using \"TODO\"."
        );
    }

    #[test]
    fn a_custom_message_wins_verbatim_in_every_locale() {
        let options = json!({
            "terms": [{
                "expected": "JavaScript",
                "patterns": ["Javascript"],
                "message": "カスタムメッセージ"
            }]
        });
        let en = Prh::from_options_with_locale(&options, MessageLocale::En);
        let diags = diagnose(&en, "Javascript\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, "カスタムメッセージ");
    }

    #[test]
    fn prh_builds_the_rule_with_the_requested_locale() {
        use crate::build_rule_with_locale;
        let rule = build_rule_with_locale(
            "prh",
            &json!({ "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }] }),
            None,
            MessageLocale::En,
        )
        .unwrap();
        assert_eq!(rule.meta().id.as_str(), ID);
        let diags = diagnose(rule.as_ref(), "Javascript\n");
        assert_eq!(
            diags[0].message,
            "Terminology: use \"JavaScript\" instead of \"Javascript\"."
        );
    }

    #[test]
    fn build_rule_routes_the_terms_option() {
        let rule = build_rule(
            ID,
            &json!({ "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }] }),
            None,
        )
        .unwrap();
        assert_eq!(diagnose(rule.as_ref(), "use Javascript\n").len(), 1);
    }

    #[test]
    fn patterns_inside_code_spans_are_left_alone() {
        // Inline code is a separate node kind (not TEXT), so a pattern inside `code` is not touched.
        let rule = rule_with(json!([{ "expected": "JavaScript", "patterns": ["Javascript"] }]));
        assert!(diagnose(&rule, "use `Javascript` here\n").is_empty());
    }

    #[test]
    fn rewrites_a_regex_pattern_with_a_capture_template() {
        // The canonical prh form: a regex pattern whose `expected` is a `$1` capture template.
        let rule = rule_with(json!([{
            "expected": "（$1）",
            "regexPatterns": [{ "source": "\\(([^)]+)\\)" }]
        }]));
        let diags = diagnose(&rule, "これは(補足)です。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes.len(), 1);
        assert_eq!(diags[0].fixes[0].replacement, "（補足）");
    }

    #[test]
    fn a_regex_literal_in_patterns_is_compiled_as_regex() {
        let rule = rule_with(json!([{
            "expected": "（$1）",
            "patterns": ["/\\(([^)]+)\\)/"]
        }]));
        let diags = diagnose(&rule, "これは(補足)です。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "（補足）");
    }

    #[test]
    fn a_regex_literal_in_patterns_honors_the_i_flag() {
        let rule = rule_with(json!([{
            "expected": "JavaScript",
            "patterns": ["/javascript/i"]
        }]));
        let diags = diagnose(&rule, "I love JAVASCRIPT today.\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "JavaScript");
    }

    #[test]
    fn allow_excludes_matches_inside_allowed_occurrences() {
        let rule = rule_with(json!([{
            "expected": "JavaScript",
            "patterns": ["Javascript"],
            "allow": ["「Javascript」", "JavascriptX", "YJavascript"]
        }]));
        let src = "「Javascript」と JavascriptX と YJavascript と Javascript。\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(
            &src[diags[0].span.start as usize..diags[0].span.end as usize],
            "Javascript"
        );
    }

    #[test]
    fn word_boundary_skips_ascii_embedded_matches_but_allows_japanese_neighbors() {
        let rule = rule_with(json!([{
            "expected": "Cookie",
            "patterns": ["cookie"],
            "wordBoundary": true
        }]));
        assert!(diagnose(&rule, "Mycookie and cookie1 and foocookiebar\n").is_empty());
        let diags = diagnose(&rule, "cookieを使う。はcookie。\n");
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert!(diags.iter().all(|d| d.fixes[0].replacement == "Cookie"));
    }

    #[test]
    fn proofdict_ascii_word_boundary_ignores_compounds_but_matches_japanese_neighbors() {
        let rule = rule_with(json!([
            { "expected": "WebKit", "patterns": ["webkit"], "wordBoundary": true },
            { "expected": "Angular", "patterns": ["angular"], "wordBoundary": true },
            { "expected": "Microsoft", "patterns": ["Microsfot"], "wordBoundary": true },
            { "expected": "WebDriver", "patterns": ["Webdriver"], "wordBoundary": true }
        ]));
        assert!(
            diagnose(&rule, "XXXwebkit angulardart MicrosfotV WebdriverIO\n").is_empty(),
            "ASCII compound neighbors must be ignored"
        );
        let diags = diagnose(&rule, "これはwebkitです。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "WebKit");
    }

    #[test]
    fn regexp_must_empty_skips_matches_whose_template_is_non_empty() {
        let rule = rule_with(json!([{
            "expected": "ソフトウェア",
            "patterns": ["/(日経)?ソフトウエア/"],
            "regexpMustEmpty": "$1"
        }]));
        let diags = diagnose(&rule, "日経ソフトウエアとソフトウエア。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "ソフトウェア");
    }

    #[test]
    fn a_custom_message_replaces_the_default_diagnostic() {
        let rule = rule_with(json!([{
            "expected": "JavaScript",
            "patterns": ["Javascript"],
            "message": "use JavaScript, not Javascript"
        }]));
        let diags = diagnose(&rule, "Javascript\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, "use JavaScript, not Javascript");
    }

    #[test]
    fn a_blank_custom_message_falls_back_to_the_default() {
        let rule = rule_with(json!([{
            "expected": "JavaScript",
            "patterns": ["Javascript"],
            "message": "   \t "
        }]));
        let diags = diagnose(&rule, "Javascript\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(!diags[0].message.trim().is_empty());
        assert!(
            diags[0].message.contains("JavaScript"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn autofix_false_reports_without_a_fix_and_allows_empty_expected() {
        let rule = rule_with(json!([{
            "expected": "",
            "patterns": ["TODO"],
            "autofix": false,
            "message": "remove TODO"
        }]));
        let diags = diagnose(&rule, "TODO fix me\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(diags[0].fixes.is_empty());
        assert_eq!(diags[0].message, "remove TODO");
    }

    #[test]
    fn an_absent_expected_is_accepted_when_autofix_is_false() {
        let rule = rule_with(json!([{
            "patterns": ["TODO"],
            "autofix": false,
            "message": "remove TODO"
        }]));
        let diags = diagnose(&rule, "TODO\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(diags[0].fixes.is_empty());
    }

    #[test]
    fn validate_term_options_reports_only_uncompilable_regexes() {
        let options = json!({
            "terms": [
                {
                    "expected": "Bad",
                    "regexPatterns": [{ "source": "[unclosed" }],
                    "patterns": ["/[/", "literal", "/ok/"]
                },
                {
                    "expected": "Good",
                    "regexPatterns": [{ "source": "(?=x)" }]
                }
            ]
        });
        let issues = validate_term_options(&options);
        assert_eq!(
            issues,
            vec![
                PatternCompileIssue {
                    expected: "Bad".to_string(),
                    pattern: "[".to_string(),
                },
                PatternCompileIssue {
                    expected: "Bad".to_string(),
                    pattern: "[unclosed".to_string(),
                },
            ]
        );
    }

    #[test]
    fn verify_term_specs_reports_passing_and_failing_specs() {
        let options = json!({
            "terms": [
                {
                    "expected": "JavaScript",
                    "patterns": ["Javascript"],
                    "specs": [
                        { "from": "I use Javascript.", "to": "I use JavaScript." },
                        { "from": "Javascript", "to": "TypeScript" }
                    ]
                }
            ]
        });
        let failures = verify_term_specs(&options);
        assert_eq!(
            failures,
            vec![SpecFailure {
                expected: "JavaScript".to_string(),
                from: "Javascript".to_string(),
                want: "TypeScript".to_string(),
                got: "JavaScript".to_string(),
            }]
        );
    }

    #[test]
    fn the_i_flag_matches_case_insensitively() {
        let rule = rule_with(json!([{
            "expected": "JavaScript",
            "regexPatterns": [{ "source": "javascript", "ignoreCase": true }]
        }]));
        let diags = diagnose(&rule, "I love JAVASCRIPT today.\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "JavaScript");
    }

    #[test]
    fn a_regex_match_already_in_expected_form_is_not_flagged() {
        // The replacement equals the matched text → no-op, so it must not be reported (idempotent).
        let rule = rule_with(json!([{
            "expected": "$1",
            "regexPatterns": [{ "source": "(foo)" }]
        }]));
        assert!(diagnose(&rule, "foo bar\n").is_empty());
    }

    #[test]
    fn a_regex_match_inside_the_expected_replacement_is_not_flagged() {
        let rule = rule_with(json!([{
            "expected": "Pointer Events",
            "patterns": ["/pointer event/i"]
        }]));
        assert!(diagnose(&rule, "Pointer Events\n").is_empty());

        let singular = diagnose(&rule, "pointer event\n");
        assert_eq!(singular.len(), 1, "{singular:?}");
        assert_eq!(singular[0].fixes[0].replacement, "Pointer Events");

        let plural = diagnose(&rule, "pointer events\n");
        assert_eq!(plural.len(), 1, "{plural:?}");
        assert_eq!(plural[0].fixes[0].replacement, "Pointer Events");
    }

    #[test]
    fn an_uncompilable_regex_is_skipped() {
        // A genuinely invalid pattern is dropped at construction (no panic, no diagnostic).
        let rule = rule_with(json!([{
            "expected": "X",
            "regexPatterns": [{ "source": "[unclosed" }]
        }]));
        assert!(diagnose(&rule, "xxx\n").is_empty());
    }

    #[test]
    fn a_zero_width_lookahead_compiles_safely_and_emits_no_diagnostics() {
        // Lookahead compiled by the fancy fallback must not report empty, zero-width rewrites.
        let rule = rule_with(json!([{
            "expected": "y",
            "regexPatterns": [{ "source": "(?=x)" }]
        }]));
        assert!(diagnose(&rule, "xxx\n").is_empty());
    }

    #[test]
    fn negative_lookahead_with_a_capture_template() {
        let rule = rule_with(json!([{
            "expected": "$1とき",
            "regexPatterns": [{ "source": "(の)時(?!点|代|々|間)" }]
        }]));
        let diags = diagnose(&rule, "その時、その時点、その時代、その時間。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "のとき");
    }

    #[test]
    fn positive_lookahead_rewrites_only_when_followed_by_the_condition() {
        let rule = rule_with(json!([{
            "expected": "サーバー",
            "regexPatterns": [{ "source": "サーバ(?=環境)" }]
        }]));
        let diags = diagnose(&rule, "新しいサーバ環境です。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "サーバー");
        assert!(diagnose(&rule, "新しいサーバです。\n").is_empty());
    }

    #[test]
    fn negative_lookbehind_leaves_the_excluded_context_alone() {
        let rule = rule_with(json!([{
            "expected": "とき",
            "regexPatterns": [{ "source": "(?<!同)時" }]
        }]));
        let diags = diagnose(&rule, "時に、同時に。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "とき");
    }

    #[test]
    fn positive_lookbehind_rewrites_only_after_hiragana() {
        let rule = rule_with(json!([{
            "expected": "ください",
            "regexPatterns": [{ "source": "(?<=[ぁ-ん])下さい" }]
        }]));
        let diags = diagnose(&rule, "お願い下さい。確認下さい。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "ください");
    }

    #[test]
    fn a_backreference_matches_repeated_text() {
        let rule = rule_with(json!([{
            "expected": "X",
            "regexPatterns": [{ "source": r"([ぁ-ん])\1" }]
        }]));
        let diags = diagnose(&rule, "ああと、あい。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "X");
    }

    #[test]
    fn a_unicode_property_class_uses_the_linear_fast_path() {
        let compiled = compile_regex(&json!({ "source": r"\p{Hiragana}+" })).unwrap();
        assert!(matches!(compiled, CompiledRegex::Linear(_)));

        let rule = rule_with(json!([{
            "expected": "かな",
            "regexPatterns": [{ "source": r"\p{Hiragana}+" }]
        }]));
        let diags = diagnose(&rule, "あいう\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "かな");
    }

    #[test]
    fn engine_selection_uses_linear_unless_fancy_features_are_needed() {
        let linear = compile_regex(&json!({ "source": "サーバ" })).unwrap();
        assert!(matches!(linear, CompiledRegex::Linear(_)));

        let lookahead = compile_regex(&json!({ "source": "(?=x)" })).unwrap();
        assert!(matches!(lookahead, CompiledRegex::Fancy(_)));

        let backreference = compile_regex(&json!({ "source": r"([ぁ-ん])\1" })).unwrap();
        assert!(matches!(backreference, CompiledRegex::Fancy(_)));
    }

    #[test]
    fn a_catastrophic_fancy_pattern_stops_at_the_backtrack_limit() {
        // The lookahead forces the fancy path; the nested quantifier would backtrack
        // catastrophically without the step limit. It must complete with no panic and no diag.
        let source = "(?=a)(a+)+b";
        let compiled = compile_regex(&json!({ "source": source })).unwrap();
        assert!(matches!(compiled, CompiledRegex::Fancy(_)));

        let rule = rule_with(json!([{
            "expected": "x",
            "regexPatterns": [{ "source": source }]
        }]));
        let text = format!("{}!", "a".repeat(40));
        assert!(diagnose(&rule, &text).is_empty());
    }

    #[test]
    fn literal_and_regex_patterns_coexist_on_one_term() {
        let rule = rule_with(json!([{
            "expected": "JavaScript",
            "patterns": ["Javascript"],
            "regexPatterns": [{ "source": "java-script", "ignoreCase": true }]
        }]));
        let diags = diagnose(&rule, "use Javascript and JAVA-SCRIPT.\n");
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert!(diags.iter().all(|d| d.fixes[0].replacement == "JavaScript"));
    }

    #[test]
    fn the_i_and_m_flags_compile_together() {
        // Both flags fold into a leading `(?im)` group at compile time; the pattern still rewrites.
        let rule = rule_with(json!([{
            "expected": "JavaScript",
            "regexPatterns": [{ "source": "javascript", "ignoreCase": true, "multiline": true }]
        }]));
        let diags = diagnose(&rule, "use JavaScript or javascript here.\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "JavaScript");
    }

    #[test]
    fn a_zero_width_regex_match_is_left_alone() {
        // A pattern that can match the empty string must not emit empty, zero-width rewrites.
        let rule = rule_with(json!([{
            "expected": "x",
            "regexPatterns": [{ "source": "a*" }]
        }]));
        assert!(diagnose(&rule, "bbb\n").is_empty());
    }

    #[test]
    fn expand_template_covers_every_dollar_form() {
        // Two indexed groups: `$0` = "foo-bar", `$1` = "foo", `$2` = "bar".
        let re = regex::Regex::new(r"(\w+)-(\w+)").unwrap();
        let caps = re.captures("foo-bar").unwrap();
        let expand =
            |template: &str| expand_template(template, |n| caps.get(n).map(|m| m.as_str()));

        // Bare `$N`, the braced `${N}`, and `$0` (the whole match).
        assert_eq!(expand("$1"), "foo");
        assert_eq!(expand("${2}"), "bar");
        assert_eq!(expand("$0"), "foo-bar");
        assert_eq!(expand("[${1}/$2]"), "[foo/bar]");
        // An absent group expands to nothing, in either form.
        assert_eq!(expand("a${9}b"), "ab");
        assert_eq!(expand("a$9b"), "ab");
        // `$$` is a literal dollar.
        assert_eq!(expand("$$1"), "$1");
        // Malformed `${…}` — unterminated, or non-numeric — is kept verbatim.
        assert_eq!(expand("${1"), "${1");
        assert_eq!(expand("${x}"), "${x}");
        assert_eq!(expand("${}"), "${}");
        // A `$` not followed by a digit/brace/`$` is kept verbatim, trailing one included.
        assert_eq!(expand("$x"), "$x");
        assert_eq!(expand("a$"), "a$");
        // An index that overflows `usize` is kept literally rather than panicking.
        assert_eq!(
            expand("$99999999999999999999999999"),
            "$99999999999999999999999999"
        );
    }

    #[test]
    fn many_literal_terms_overlapping_patterns_and_idempotency() {
        // 100+ terms: one per synthetic code token plus extra overlapping patterns and
        // prefix/suffix/interior containment cases.
        let mut terms: Vec<Value> = (0..120)
            .map(|i| {
                json!({
                    "expected": format!("expected{i:03}"),
                    "patterns": [format!("term{i:03}")],
                })
            })
            .collect();
        terms.push(json!({ "expected": "サーバー", "patterns": ["サーバ"] }));
        terms.push(json!({ "expected": "Webサーバー", "patterns": ["Webサーバ"] }));
        terms.push(json!({ "expected": "same", "patterns": ["same"] }));
        terms.push(json!({ "expected": "XJavaScript", "patterns": ["JavaScript"] }));
        let rule = rule_with(Value::Array(terms));

        let mut src = String::new();
        for i in 0..120 {
            src.push_str(&format!("term{i:03} "));
        }
        src.push_str("サーバー Webサーバー XJavaScript same\n");
        let diags = diagnose(&rule, &src);
        assert_eq!(diags.len(), 120, "{diags:?}");
        for (i, d) in diags.iter().enumerate() {
            assert_eq!(d.fixes.len(), 1, "{d:?}");
            assert_eq!(d.fixes[0].replacement, format!("expected{i:03}"));
            let matched = src.get(d.span.start as usize..d.span.end as usize);
            let expected_match = format!("term{i:03}");
            assert_eq!(matched, Some(expected_match.as_str()));
        }

        let overlap = diagnose(&rule, "Webサーバが速い。\n");
        assert_eq!(overlap.len(), 2, "{overlap:?}");
        let replacements: Vec<&str> = overlap
            .iter()
            .filter_map(|d| d.fixes.first().map(|f| f.replacement.as_str()))
            .collect();
        assert!(replacements.contains(&"サーバー"), "{replacements:?}");
        assert!(replacements.contains(&"Webサーバー"), "{replacements:?}");

        assert!(diagnose(&rule, "WebサーバーとサーバーとXJavaScriptとsame\n").is_empty());

        let repeated = diagnose(&rule, "term000 term000 term001\n");
        assert_eq!(repeated.len(), 3, "{repeated:?}");
    }

    fn regex_matches(source: &str, text: &str) -> bool {
        let compiled = compile_regex(&json!({ "source": source })).expect("compiles");
        match &compiled {
            CompiledRegex::Linear(re) => re.captures_iter(text).any(|caps| caps.get(0).is_some()),
            CompiledRegex::Fancy(re) => {
                for result in re.captures_iter(text) {
                    let Ok(caps) = result else { break };
                    if caps.get(0).is_some() {
                        return true;
                    }
                }
                false
            }
        }
    }

    #[test]
    fn normalize_js_regex_converts_surrogate_classes_and_slashes() {
        assert_eq!(
            normalize_js_regex(r"[\uD840-\uD87F][\uDC00-\uDFFF]"),
            r"[\u{20000}-\u{2FFFF}]"
        );
        assert_eq!(
            normalize_js_regex(r"[\ud840-\ud87f][\udc00-\udfff]"),
            r"[\u{20000}-\u{2FFFF}]"
        );
        assert_eq!(
            normalize_js_regex(r"[\uD840-\uD841][\uDC00-\uDC01]"),
            r"(?:[\u{20000}-\u{20001}]|[\u{20400}-\u{20401}])"
        );
        assert_eq!(normalize_js_regex(r"a\/b"), "a/b");
        assert_eq!(normalize_js_regex(r"a\\/b"), r"a\\/b");
    }

    #[test]
    fn normalize_js_regex_rewrites_ascii_word_boundaries_outside_classes() {
        assert_eq!(normalize_js_regex(r"\bfoo\b"), r"(?-u:\b)foo(?-u:\b)");
        assert_eq!(normalize_js_regex(r"\Bfoo\B"), r"(?-u:\B)foo(?-u:\B)");
        assert_eq!(normalize_js_regex(r"[\b]"), r"[\b]");
        assert_eq!(normalize_js_regex(r"\\b"), r"\\b");
        assert_eq!(normalize_js_regex(r"[a\]]\b"), r"[a\]](?-u:\b)");
        assert_eq!(normalize_js_regex(r"\[\b"), r"\[(?-u:\b)");
    }

    #[test]
    fn js_ascii_word_boundary_matches_next_to_japanese_in_both_engines() {
        let linear = compile_regex(&json!({ "source": r"\b(b)rottli\b", "ignoreCase": true }))
            .expect("compiles");
        assert!(matches!(linear, CompiledRegex::Linear(_)));
        let linear_rule = rule_with(json!([{
            "expected": "$1rotli",
            "patterns": [r"/\b(b)rottli\b/i"]
        }]));
        assert_eq!(linear_rule.apply_text("brottli圧縮"), "brotli圧縮");
        assert_eq!(linear_rule.apply_text("XXXbrottli"), "XXXbrottli");

        let fancy =
            compile_regex(&json!({ "source": r"\bwebpac(?!k)\b" })).expect("compiles on fancy");
        assert!(matches!(fancy, CompiledRegex::Fancy(_)));
        let fancy_rule = rule_with(json!([{
            "expected": "webpack",
            "patterns": [r"/\bwebpac(?!k)\b/"]
        }]));
        assert_eq!(
            fancy_rule.apply_text("webpacのビルド速度改善"),
            "webpackのビルド速度改善"
        );
        assert_eq!(fancy_rule.apply_text("XXXwebpac"), "XXXwebpac");
    }

    #[test]
    fn normalize_js_regex_converts_mixed_surrogate_pairs() {
        assert_eq!(
            normalize_js_regex(r"\uD83D[\uDE00-\uDE4F]"),
            r"[\u{1F600}-\u{1F64F}]"
        );
        assert_eq!(normalize_js_regex(r"\uD83D[\uDE00]"), r"\u{1F600}");
        let high_class = normalize_js_regex(r"[\uD840-\uD87F]\uDC00");
        assert!(high_class.starts_with("(?:"), "{high_class}");
        assert!(high_class.contains(r"\u{20000}"), "{high_class}");
        assert!(high_class.contains(r"\u{2FC00}"), "{high_class}");
        assert!(!high_class.contains(r"\uD840"), "{high_class}");
        assert!(!high_class.contains(r"\uDC00"), "{high_class}");
        assert_eq!(normalize_js_regex(r"[\uD83D]\uDE00"), r"\u{1F600}");
    }

    #[test]
    fn mixed_surrogate_pair_patterns_compile_and_match() {
        let options = json!({
            "terms": [
                {
                    "patterns": [r"/\uD83D[\uDE00-\uDE4F]/", r"/[\uD840-\uD87F]\uDC00/"],
                    "autofix": false
                }
            ]
        });
        assert!(validate_term_options(&options).is_empty());

        assert!(regex_matches(r"\uD83D[\uDE00-\uDE4F]", "\u{1F600}"));
        assert!(!regex_matches(r"\uD83D[\uDE00-\uDE4F]", "\u{1F650}"));
        assert!(regex_matches(r"[\uD840-\uD87F]\uDC00", "\u{20000}"));
        assert!(regex_matches(r"[\uD840-\uD87F]\uDC00", "\u{2FC00}"));
        assert!(!regex_matches(r"[\uD840-\uD87F]\uDC00", "\u{20100}"));
    }

    #[test]
    fn smarthr_surrogate_and_lookbehind_patterns_compile_and_match() {
        let patterns = [
            r"(?<![々〇〻\u3400-\u9FFF\uF900-\uFAFF]|[\uD840-\uD87F][\uDC00-\uDFFF])側([にへが])",
            r"([\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF]|[\uD840-\uD87F][\uDC00-\uDFFF]|[ぁ-んァ-ヶ])![^!\?]",
            r"([\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF]|[\uD840-\uD87F][\uDC00-\uDFFF]|[ぁ-んァ-ヶ])\?[^!\?]",
        ];
        let options = json!({
            "terms": patterns
                .iter()
                .map(|pattern| json!({ "expected": "", "autofix": false, "patterns": [format!("/{pattern}/")] }))
                .collect::<Vec<_>>()
        });
        assert!(validate_term_options(&options).is_empty());

        assert!(regex_matches(patterns[0], "の側に"));
        assert!(!regex_matches(patterns[0], "駅側に"));
        assert!(!regex_matches(patterns[0], "𠀋側に"));

        assert!(regex_matches(patterns[1], "あ!あ"));
        assert!(regex_matches(patterns[1], "𠀋!あ"));
        assert!(!regex_matches(patterns[1], "𠀋!"));

        assert!(regex_matches(patterns[2], "あ?あ"));
        assert!(regex_matches(patterns[2], "𠀋?あ"));
        assert!(!regex_matches(patterns[2], "𠀋?"));
    }

    #[test]
    fn smarthr_regex_pattern_diagnostics_fire_through_prh() {
        let pattern =
            r"(?<![々〇〻\u3400-\u9FFF\uF900-\uFAFF]|[\uD840-\uD87F][\uDC00-\uDFFF])側([にへが])";
        let rule = rule_with(json!([{
            "expected": "",
            "autofix": false,
            "patterns": [format!("/{pattern}/")],
            "message": "「側に」ではなく「脇に」などを検討してください"
        }]));
        let diags = diagnose(&rule, "の側に、駅側に、𠀋側に。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(diags[0].fixes.is_empty());
    }

    #[test]
    fn combination_word_allow_ignores_compound_words() {
        let rule = rule_with(json!([{
            "expected": "WebKit",
            "patterns": ["webkit"],
            "allow": ["{{COMBINATION_WORD}}"]
        }]));
        let src = "node-webkit webkit-transform my_webkit webkit_bar webkit.\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(
            &src[diags[0].span.start as usize..diags[0].span.end as usize],
            "webkit"
        );
    }

    #[test]
    fn allow_regex_ignores_covered_literal_and_regex_matches() {
        let literal = rule_with(json!([{
            "expected": "ECMAScript",
            "patterns": ["ECMASCRIPT"],
            "allow": ["/ECMASCRIPT\\d+/"]
        }]));
        let diags = diagnose(&literal, "ECMASCRIPT5 と ECMASCRIPT と ECMASCRIPT6。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "ECMAScript");

        let regex = rule_with(json!([{
            "expected": "WebKit",
            "regexPatterns": [{ "source": "webkit" }],
            "allow": ["/node-webkit/"]
        }]));
        let diags = diagnose(&regex, "node-webkit と webkit。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "WebKit");
    }

    #[test]
    fn diagnostic_only_prohibited_phrases_fire_for_literal_and_regex() {
        let rule = rule_with(json!([
            { "patterns": ["TODO"], "autofix": false },
            { "regexPatterns": [{ "source": "FIXME\\d+" }], "autofix": false }
        ]));
        let diags = diagnose(&rule, "TODO FIXME42\n");
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert!(diags.iter().all(|d| d.fixes.is_empty()), "{diags:?}");
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("禁止表現") && d.message.contains("TODO")),
            "{diags:?}"
        );
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("禁止表現") && d.message.contains("FIXME42")),
            "{diags:?}"
        );
    }

    #[test]
    fn inline_term_without_expected_matches_raw_term_entry_semantics() {
        let rule = rule_with(json!([{ "patterns": ["TODO"] }]));
        let diags = diagnose(&rule, "TODO\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert!(diags[0].fixes.is_empty(), "{diags:?}");
        assert!(
            diags[0].message.contains("禁止表現") && diags[0].message.contains("TODO"),
            "{diags:?}"
        );

        let skipped = rule_with(json!([{ "patterns": ["TODO"], "autofix": true }]));
        assert!(diagnose(&skipped, "TODO\n").is_empty());
    }

    #[test]
    fn autofix_false_still_skips_already_expected_literal_and_regex() {
        let literal = rule_with(json!([{
            "expected": "サーバー",
            "patterns": ["サーバ"],
            "autofix": false
        }]));
        assert!(diagnose(&literal, "サーバーを使います。\n").is_empty());
        let flagged = diagnose(&literal, "サーバを使います。\n");
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert!(flagged[0].fixes.is_empty());

        let regex = rule_with(json!([{
            "expected": "JavaScript",
            "patterns": ["/javascript/i"],
            "autofix": false
        }]));
        assert!(diagnose(&regex, "JavaScriptを使います。\n").is_empty());
        let flagged_rx = diagnose(&regex, "javascriptを使います。\n");
        assert_eq!(flagged_rx.len(), 1, "{flagged_rx:?}");
        assert!(flagged_rx[0].fixes.is_empty());
    }

    #[test]
    fn zero_width_allow_regex_does_not_suppress_matches() {
        let linear = rule_with(json!([{
            "patterns": ["TODO"],
            "allow": ["/z*/"],
            "autofix": false
        }]));
        assert_eq!(diagnose(&linear, "TODO\n").len(), 1);

        let fancy = rule_with(json!([{
            "patterns": ["TODO"],
            "allow": ["/(?=T)/"],
            "autofix": false
        }]));
        assert_eq!(diagnose(&fancy, "TODO\n").len(), 1);
    }

    #[test]
    fn verify_term_specs_respects_proofdict_allows() {
        let options = json!({
            "terms": [{
                "expected": "WebKit",
                "patterns": ["webkit"],
                "allow": ["{{COMBINATION_WORD}}", "/node-webkit/"],
                "specs": [
                    { "from": "node-webkit と webkit", "to": "node-webkit と WebKit" }
                ]
            }]
        });
        assert!(verify_term_specs(&options).is_empty());
    }

    #[test]
    fn surrogate_pair_with_trailing_quantifier_is_not_rewritten_but_grouped_pair_is() {
        for bad in [
            r"/\uD83D[\uDE00]{2}/",
            r"/[\uD83D]\uDE00{2}/",
            r"/\uD83D\uDE00+/",
            r"/[\uD840-\uD87F][\uDC00-\uDFFF]+/",
        ] {
            let options = json!({
                "terms": [{ "expected": "X", "patterns": [bad] }]
            });
            assert_eq!(
                validate_term_options(&options).len(),
                1,
                "{bad} must fail validation instead of changing quantifier semantics"
            );
            let rule = Prh::from_options(&options);
            assert!(diagnose(&rule, "😀😀\n").is_empty(), "{bad}");
        }

        let grouped = rule_with(json!([{
            "expected": "X",
            "patterns": [r"/(?:\uD83D[\uDE00]){2}/"]
        }]));
        let diags = diagnose(&grouped, "😀😀\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "X");
    }
}
