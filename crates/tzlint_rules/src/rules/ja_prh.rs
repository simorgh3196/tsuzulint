//! `ja-prh` — terminology / 表記ゆれ checking with autofix, the tzlint counterpart of `prh`.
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
//! surface rule (no morphology) and JA-scoped (R5).

use aho_corasick::AhoCorasick;
use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "ja-prh";

/// Maximum number of backtracking steps the `fancy-regex` fallback may take while matching one
/// pattern against one text node. A pattern that exceeds it (e.g. a catastrophic-backtracking
/// expression) stops matching cleanly instead of hanging; it emits no diagnostics for that node.
const FANCY_BACKTRACK_LIMIT: usize = 100_000;

/// The JS regular-expression flags a `/source/flags` pattern may carry after the closing `/`.
/// Only `i` and `m` change matching; the rest are accepted so a real regex pattern is still
/// recognized, but have no effect. Mirroring `tzlint_core::prh::parse_prh_pattern_str` keeps the
/// classifier identical (the rules crate deliberately does not depend on `tzlint_core`).
const JS_REGEX_FLAGS: &str = "dgimsuvy";

/// A compiled `ja-prh` regex pattern. Standard patterns use the linear-time `regex` engine; only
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

/// One terminology entry: the preferred spelling and the spellings that should become it.
struct Term {
    /// The preferred spelling. For a regex match it is a replacement *template* (may carry
    /// `$1`-style capture references); for a literal match it is used verbatim.
    expected: String,
    /// Literal disallowed spellings, matched verbatim and case-sensitively.
    literals: Vec<String>,
    /// Regex disallowed spellings (prh `/source/flags`), compiled once at construction.
    regexes: Vec<CompiledRegex>,
    /// Strings whose occurrences mark ranges where matches are ignored.
    allow: Vec<String>,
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
    /// Index into [`JaPrh::terms`] of the term that owns this pattern (for `expected`/fix).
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
pub struct JaPrh {
    meta: RuleMeta,
    terms: Vec<Term>,
    /// Non-empty, non-degenerate literal patterns across all terms, in term/pattern order.
    literals: Vec<LiteralEntry>,
    /// One automaton over every literal pattern, compiled once at construction.
    literal_ac: Option<AhoCorasick>,
}

impl JaPrh {
    /// Construct with no terms (a no-op until `options.terms` supplies some).
    pub fn new() -> Self {
        JaPrh {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT]).for_language(Lang::JA),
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
        let mut rule = Self::new();
        let Some(entries) = options.get("terms").and_then(Value::as_array) else {
            return rule;
        };
        for entry in entries {
            let autofix = entry
                .get("autofix")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let expected = match entry.get("expected").and_then(Value::as_str) {
                Some(expected) => expected.to_string(),
                None if !autofix => String::new(),
                None => continue,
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
                        .map(str::to_string)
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
                // A pattern equal to the expected form would loop; skip the degenerate equal case
                // and let the "already expected" filter handle patterns contained in it.
                if pattern.is_empty() || *pattern == term.expected {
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

impl Default for JaPrh {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for JaPrh {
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
            let msg = term
                .message
                .clone()
                .unwrap_or_else(|| message(matched, &replacement));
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
                let msg = term
                    .message
                    .clone()
                    .unwrap_or_else(|| message(matched, &replacement));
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
    !is_already_expected(term, text, pattern, off)
}

/// Whether `off`'s literal match inside `text` lies within an existing occurrence of the term's
/// expected spelling (the idempotence guard for literal rewrites).
fn is_already_expected(term: &Term, text: &str, pattern: &str, off: usize) -> bool {
    let mut idx = 0usize;
    while idx < term.expected.len() {
        let Some(tail) = term.expected.get(idx..) else {
            break;
        };
        let Some(rel) = tail.find(pattern) else {
            break;
        };
        let pos = idx + rel;
        if let Some(start) = off.checked_sub(pos)
            && text
                .get(start..)
                .is_some_and(|rest| rest.starts_with(term.expected.as_str()))
        {
            return true;
        }
        let Some(next) = term.expected.get(pos..).and_then(|s| s.chars().next()) else {
            break;
        };
        idx = pos + next.len_utf8();
    }
    false
}

/// Whether the byte range `start..end` lies inside an occurrence of any `allow` string in `text`.
fn is_within_allow(text: &str, start: usize, end: usize, allow: &[String]) -> bool {
    for allowed in allow {
        if allowed.is_empty() {
            continue;
        }
        let mut from = 0usize;
        while let Some(rel) = text
            .get(from..)
            .and_then(|rest| rest.find(allowed.as_str()))
        {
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
    }
    false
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
    if replacement == whole_text {
        return None;
    }
    Some(replacement)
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
    let pattern = regex_pattern_string(source, ignore_case, multiline);
    if let Ok(re) = regex::Regex::new(&pattern) {
        return Some(CompiledRegex::Linear(re));
    }
    fancy_regex::RegexBuilder::new(&pattern)
        .backtrack_limit(FANCY_BACKTRACK_LIMIT)
        .build()
        .ok()
        .map(CompiledRegex::Fancy)
}

/// Whether a regex source compiles on at least one of the two engines.
fn regex_compiles(source: &str, ignore_case: bool, multiline: bool) -> bool {
    let pattern = regex_pattern_string(source, ignore_case, multiline);
    if regex::Regex::new(&pattern).is_ok() {
        return true;
    }
    fancy_regex::RegexBuilder::new(&pattern)
        .backtrack_limit(FANCY_BACKTRACK_LIMIT)
        .build()
        .is_ok()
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
        let rule = JaPrh::from_options(&single);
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

/// The Japanese diagnostic for a 表記ゆれ hit.
fn message(pattern: &str, expected: &str) -> String {
    format!("表記ゆれ: 「{pattern}」は「{expected}」に統一してください。")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_rule;
    use crate::test_support::diagnose;
    use serde_json::json;

    fn rule_with(terms: Value) -> JaPrh {
        JaPrh::from_options(&json!({ "terms": terms }))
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
        let rule = JaPrh::from_options(&json!({
            "terms": [{ "expected": "全角", "pattern": "ぜんかく" }]
        }));
        let diags = diagnose(&rule, "これはぜんかくです。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "全角");
    }

    #[test]
    fn no_terms_configured_is_a_no_op() {
        assert!(diagnose(&JaPrh::new(), "Javascript everywhere.\n").is_empty());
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
}
