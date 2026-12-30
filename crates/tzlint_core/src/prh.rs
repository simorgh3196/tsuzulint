//! Parsing of [`prh`](https://github.com/prh/prh) dictionary files (`.prh.yml`) and the
//! TsuzuLint extended terminology dictionary into neutral models the `ja-prh` rule consumes.
//!
//! This module is the **pure parser** half of prh-dictionary support: it turns dictionary text
//! into a [`PrhDictionary`] (the dictionary's `version`, its `imports`, and its `rules`) or a
//! [`TermDictionary`] (the extended TsuzuLint terminology model: `version`, `imports`, and
//! `terms`). Each `pattern` / `patterns` entry is classified as either a
//! [`PrhPattern::Literal`] substring or a [`PrhPattern::Regex`] (a `/source/flags` JS-style
//! regular expression). It does **no** I/O — reading the file, resolving `imports`, and feeding
//! the terms to the rule are the caller's job (the CLI, which owns the [`Host`](crate::io::Host)).
//!
//! ## prh format coverage
//!
//! Supported: the top-level `version` / `imports` / `rules`; both plain string and object-form
//! `imports` (`path`, `disableImports`, `ignoreRules`); shorthand rules (a bare string, or an
//! object with only `expected`); per-rule `expected` (which doubles as the replacement template —
//! it may carry `$1`-style capture references for a regex pattern), `pattern` (a single string),
//! `patterns` (a list), `options.wordBoundary`, `regexpMustEmpty`, `specs`, and the optional
//! `prh` note/message. A pattern written as `/source/flags` is a regex (only the JS flags `i`
//! and `m` are honored; the rest are accepted and ignored); any other string is a literal. A
//! shorthand rule derives a regex pattern from `expected` covering case and half-width/full-width
//! variants of ASCII/full-width Latin letters and digits; a rule with no usable pattern and no
//! alphanumeric character to derive from is dropped (it could never match).
//!
//! ## Extended TsuzuLint terminology dictionary
//!
//! [`TermDictionary`] is the richer, explicitly versioned model used by TsuzuLint tooling. It is
//! parsed from YAML or JSONC with [`parse_term_dictionary`], and a parsed prh dictionary can be
//! migrated into it losslessly with [`prh_to_term_dictionary`].

use std::fmt;

use serde::{Deserialize, Serialize};

/// A parsed prh dictionary: its schema `version`, the files it `imports`, and its `rules`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrhDictionary {
    /// The declared schema `version` (prh uses `1`), or `None` when absent.
    pub version: Option<u64>,
    /// Imported prh dictionaries (resolved by the caller).
    pub imports: Vec<PrhImport>,
    /// The terminology rules, in document order, with unusable rules dropped.
    pub rules: Vec<PrhRule>,
}

/// One entry in a prh dictionary's `imports` list.
///
/// YAML accepts either a bare path string (`- ./common.yml`) or an object with `path`,
/// `disableImports`, and `ignoreRules`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrhImport {
    /// The relative path to the imported dictionary (resolved by the caller).
    pub path: String,
    /// Whether the imported dictionary's own `imports` are ignored.
    pub disable_imports: bool,
    /// Rules from the imported dictionary that should be skipped.
    pub ignore_rules: Vec<PrhIgnoreRule>,
}

/// A rule ignored while importing another prh dictionary, matching by `pattern` and/or
/// `expected`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrhIgnoreRule {
    /// A pattern string that identifies the rule to ignore.
    pub pattern: Option<String>,
    /// An expected spelling that identifies the rule to ignore.
    pub expected: Option<String>,
}

/// One prh rule: the `expected` spelling (also the replacement template) and the patterns that
/// should be rewritten to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrhRule {
    /// The preferred spelling. For a [`PrhPattern::Regex`] match this is a replacement *template*
    /// and may contain `$1`-style references to the pattern's capture groups.
    pub expected: String,
    /// The disallowed spellings to rewrite, each a literal or a regular expression.
    pub patterns: Vec<PrhPattern>,
    /// The explicit `options.wordBoundary` setting, or the shorthand-derived default.
    pub word_boundary: Option<bool>,
    /// An optional replacement/capture template that must expand to empty for a regex match to
    /// apply (upstream prh's `regexpMustEmpty`).
    pub regexp_must_empty: Option<String>,
    /// Test cases asserting that rewriting `from` produces `to`.
    pub specs: Vec<PrhSpec>,
    /// An optional note/message carried by the rule (`prh` in upstream dictionaries).
    pub prh: Option<String>,
    /// Whether `patterns` was derived from `expected` rather than given explicitly.
    pub derived_from_expected: bool,
}

/// A prh spec test case: rewriting `from` should produce `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrhSpec {
    /// The input text to rewrite.
    pub from: String,
    /// The expected rewritten text.
    pub to: String,
}

/// A pattern that should be rewritten to its rule's `expected` spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrhPattern {
    /// A literal substring (matched verbatim, case-sensitively).
    Literal(String),
    /// A JS-style regular expression written `/source/flags` in the dictionary.
    Regex {
        /// The expression source (between the delimiting slashes).
        source: String,
        /// The `i` flag — case-insensitive matching.
        ignore_case: bool,
        /// The `m` flag — `^`/`$` match at line boundaries.
        multiline: bool,
    },
}

/// An extended TsuzuLint terminology dictionary: schema version, imported dictionary paths, and
/// explicit term entries.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TermDictionary {
    /// The declared schema version, or `None` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// Relative paths to imported dictionaries (resolved by the caller).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    /// The terminology entries, in document order.
    #[serde(default)]
    pub terms: Vec<TermEntry>,
}

/// One extended terminology entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermEntry {
    /// The preferred spelling / replacement template.
    pub expected: String,
    /// Literal disallowed spellings; `/source/flags` strings are also accepted by the rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<String>,
    /// Explicit regular-expression patterns.
    #[serde(
        default,
        rename = "regexPatterns",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub regex_patterns: Vec<TermRegexPattern>,
    /// Strings whose occurrences mark ranges where matches are ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Whether to enforce ASCII word boundaries around a match.
    #[serde(default, rename = "wordBoundary", skip_serializing_if = "is_false")]
    pub word_boundary: bool,
    /// A replacement/capture template that must expand to empty for a regex match to apply.
    #[serde(
        default,
        rename = "regexpMustEmpty",
        skip_serializing_if = "Option::is_none"
    )]
    pub regexp_must_empty: Option<String>,
    /// A custom diagnostic message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Whether to emit autofix edits (default: `true`).
    #[serde(default = "default_autofix", skip_serializing_if = "is_true")]
    pub autofix: bool,
    /// Test cases asserting that rewriting `from` produces `to`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub specs: Vec<PrhSpec>,
}

impl Default for TermEntry {
    fn default() -> Self {
        TermEntry {
            expected: String::new(),
            patterns: Vec::new(),
            regex_patterns: Vec::new(),
            allow: Vec::new(),
            word_boundary: false,
            regexp_must_empty: None,
            message: None,
            autofix: true,
            specs: Vec::new(),
        }
    }
}

/// One explicit regular-expression pattern in an extended terminology entry.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TermRegexPattern {
    /// The regular-expression source.
    pub source: String,
    /// The `i` flag — case-insensitive matching.
    #[serde(default, rename = "ignoreCase", skip_serializing_if = "is_false")]
    pub ignore_case: bool,
    /// The `m` flag — `^`/`$` match at line boundaries.
    #[serde(default, skip_serializing_if = "is_false")]
    pub multiline: bool,
}

fn default_autofix() -> bool {
    true
}

/// `serde` `skip_serializing_if` helper: omit `false` boolean fields from serialized output.
fn is_false(value: &bool) -> bool {
    !*value
}

/// `serde` `skip_serializing_if` helper: omit `true` boolean fields from serialized output.
fn is_true(value: &bool) -> bool {
    *value
}

/// A failure parsing a prh or terminology dictionary.
#[derive(Debug)]
pub enum PrhError {
    /// The text did not parse as YAML/JSON, or used an unsupported YAML feature
    /// (anchors/aliases).
    Parse(String),
}

impl fmt::Display for PrhError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrhError::Parse(message) => write!(f, "failed to parse prh dictionary: {message}"),
        }
    }
}

impl std::error::Error for PrhError {}

/// The JS regular-expression flags prh patterns may carry after the closing `/`. Only `i` and `m`
/// change matching here; the others are accepted (so a real regex pattern is still recognized) but
/// have no effect. Restricting to this set keeps a literal path like `/usr/bin` from being mistaken
/// for a regex (`bin` is not all-flag characters).
const JS_REGEX_FLAGS: &str = "dgimsuvy";

/// Parse the text of a `.prh.yml` dictionary into a [`PrhDictionary`].
///
/// Lenient about content: unknown prh fields are ignored, and a rule with no usable pattern is
/// dropped (unless a shorthand pattern can be derived from an alphanumeric `expected`). Strict
/// about form: malformed YAML — or YAML anchors/aliases, which enable alias-expansion
/// denial-of-service the byte cap does not bound — is a [`PrhError::Parse`].
pub fn parse_prh(text: &str) -> Result<PrhDictionary, PrhError> {
    // A leading BOM is not valid YAML for every parser; strip one, matching the config loader.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Ok(PrhDictionary::default());
    }
    // prh dictionaries are read through the size-bounded `Host`, but YAML anchors/aliases can still
    // expand a small document into gigabytes; reject them up front, as the config loader does.
    crate::config::reject_yaml_anchors(text).map_err(PrhError::Parse)?;

    let raw: RawPrh = yaml_serde::from_str(text).map_err(|e| PrhError::Parse(e.to_string()))?;
    Ok(raw.normalize())
}

/// Parse an extended TsuzuLint terminology dictionary from YAML (`is_json == false`) or JSONC
/// (`is_json == true`).
///
/// A leading UTF-8 BOM is stripped uniformly. YAML input rejects anchors/aliases up front;
/// JSONC input goes through the same comment/trailing-comma stripper as config files.
pub fn parse_term_dictionary(text: &str, is_json: bool) -> Result<TermDictionary, PrhError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Ok(TermDictionary::default());
    }
    if is_json {
        let stripped = crate::config::strip_jsonc(text);
        if stripped.trim().is_empty() {
            return Ok(TermDictionary::default());
        }
        serde_json::from_str(&stripped).map_err(|e| PrhError::Parse(e.to_string()))
    } else {
        crate::config::reject_yaml_anchors(text).map_err(PrhError::Parse)?;
        yaml_serde::from_str(text).map_err(|e| PrhError::Parse(e.to_string()))
    }
}

/// Convert a parsed prh rule into an extended [`TermEntry`].
///
/// Literal patterns become `patterns`, regex patterns become `regexPatterns`, `prh` becomes
/// `message`, and `word_boundary` / `regexp_must_empty` / `specs` are carried over. `allow` is
/// empty and `autofix` is `true` (the prh defaults).
#[must_use]
pub fn prh_rule_to_term_entry(rule: &PrhRule) -> TermEntry {
    let mut patterns = Vec::new();
    let mut regex_patterns = Vec::new();
    for pattern in &rule.patterns {
        match pattern {
            PrhPattern::Literal(literal) => patterns.push(literal.clone()),
            PrhPattern::Regex {
                source,
                ignore_case,
                multiline,
            } => regex_patterns.push(TermRegexPattern {
                source: source.clone(),
                ignore_case: *ignore_case,
                multiline: *multiline,
            }),
        }
    }
    TermEntry {
        expected: rule.expected.clone(),
        patterns,
        regex_patterns,
        allow: Vec::new(),
        word_boundary: rule.word_boundary.unwrap_or(false),
        regexp_must_empty: rule.regexp_must_empty.clone(),
        message: rule.prh.clone(),
        autofix: true,
        specs: rule.specs.clone(),
    }
}

/// Convert a whole parsed prh dictionary into an extended [`TermDictionary`].
///
/// Imports are reduced to their paths (the extended model carries plain path strings).
#[must_use]
pub fn prh_to_term_dictionary(dict: &PrhDictionary) -> TermDictionary {
    TermDictionary {
        version: dict.version,
        imports: dict
            .imports
            .iter()
            .map(|import| import.path.clone())
            .collect(),
        terms: dict.rules.iter().map(prh_rule_to_term_entry).collect(),
    }
}

/// The raw shape deserialized from a `.prh.yml`. Unknown fields are ignored rather than rejected,
/// so a richer real-world dictionary still loads.
#[derive(Deserialize)]
struct RawPrh {
    version: Option<u64>,
    #[serde(default)]
    imports: Vec<RawImport>,
    #[serde(default)]
    rules: Vec<RawRule>,
}

/// A raw `imports` entry: either a bare path string or an object with options.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawImport {
    Path(String),
    Detailed(RawImportDetail),
}

/// The object form of an `imports` entry.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawImportDetail {
    path: String,
    #[serde(default)]
    disable_imports: bool,
    #[serde(default)]
    ignore_rules: Vec<RawIgnoreRule>,
}

/// A raw rule entry under an import's `ignoreRules`.
#[derive(Deserialize)]
struct RawIgnoreRule {
    pattern: Option<String>,
    expected: Option<String>,
}

impl RawImport {
    fn normalize(self) -> PrhImport {
        match self {
            RawImport::Path(path) => PrhImport {
                path,
                disable_imports: false,
                ignore_rules: Vec::new(),
            },
            RawImport::Detailed(detail) => PrhImport {
                path: detail.path,
                disable_imports: detail.disable_imports,
                ignore_rules: detail
                    .ignore_rules
                    .into_iter()
                    .map(|rule| PrhIgnoreRule {
                        pattern: rule.pattern,
                        expected: rule.expected,
                    })
                    .collect(),
            },
        }
    }
}

/// A raw rule: either a bare string shorthand (`- Cookie`) or an object.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawRule {
    Shorthand(String),
    Detailed(RawRuleDetail),
}

/// A raw object-form rule. `pattern` accepts either a single string or a list (some dictionaries
/// use either); `patterns` is a list. Both are merged into the normalized rule's pattern set.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawRuleDetail {
    expected: Option<String>,
    pattern: Option<StringOrList>,
    patterns: Option<Vec<String>>,
    options: Option<RawRuleOptions>,
    regexp_must_empty: Option<String>,
    #[serde(default)]
    specs: Vec<PrhSpec>,
    prh: Option<String>,
}

/// The subset of prh's per-rule `options` that affects rewriting.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawRuleOptions {
    word_boundary: Option<bool>,
}

/// A YAML scalar that may be a single string or a list of strings.
#[derive(Deserialize)]
#[serde(untagged)]
enum StringOrList {
    One(String),
    Many(Vec<String>),
}

impl StringOrList {
    fn into_vec(self) -> Vec<String> {
        match self {
            StringOrList::One(s) => vec![s],
            StringOrList::Many(v) => v,
        }
    }
}

impl RawPrh {
    fn normalize(self) -> PrhDictionary {
        let rules = self
            .rules
            .into_iter()
            .filter_map(RawRule::normalize)
            .collect();
        let imports = self.imports.into_iter().map(RawImport::normalize).collect();
        PrhDictionary {
            version: self.version,
            imports,
            rules,
        }
    }
}

impl RawRule {
    fn normalize(self) -> Option<PrhRule> {
        match self {
            RawRule::Shorthand(expected) => RawRuleDetail {
                expected: Some(expected),
                ..RawRuleDetail::default()
            }
            .normalize(),
            RawRule::Detailed(detail) => detail.normalize(),
        }
    }
}

impl RawRuleDetail {
    /// Normalize into a [`PrhRule`], or `None` when it lacks an `expected` or has no usable
    /// pattern (and no alphanumeric `expected` from which to derive one).
    fn normalize(self) -> Option<PrhRule> {
        let expected = self.expected?;
        let mut raw_patterns = self.pattern.map(StringOrList::into_vec).unwrap_or_default();
        if let Some(more) = self.patterns {
            raw_patterns.extend(more);
        }
        let had_explicit_patterns = !raw_patterns.is_empty();
        let mut patterns: Vec<PrhPattern> = raw_patterns
            .iter()
            .filter_map(|p| parse_prh_pattern_str(p))
            .collect();
        let explicit_word_boundary = self.options.and_then(|options| options.word_boundary);
        let mut derived_from_expected = false;
        let word_boundary = if patterns.is_empty() {
            if had_explicit_patterns {
                return None;
            }
            let derived = derive_pattern_from_expected(&expected)?;
            patterns.push(PrhPattern::Regex {
                source: derived,
                ignore_case: false,
                multiline: false,
            });
            derived_from_expected = true;
            match explicit_word_boundary {
                Some(value) => Some(value),
                None if has_ascii_alnum_edge(&expected) => Some(true),
                None => None,
            }
        } else {
            explicit_word_boundary
        };
        Some(PrhRule {
            expected,
            patterns,
            word_boundary,
            regexp_must_empty: self.regexp_must_empty,
            specs: self.specs,
            prh: self.prh,
            derived_from_expected,
        })
    }
}

/// Classify a raw pattern string as a regex (`/source/flags`) or a literal, returning `None` for
/// an empty pattern.
///
/// This is the single classifier shared by dictionary loading and `ja-prh` so both recognize the
/// same `/source/flags` syntax.
#[must_use]
pub fn parse_prh_pattern_str(raw: &str) -> Option<PrhPattern> {
    if let Some(regex) = parse_regex_literal(raw) {
        return Some(regex);
    }
    if raw.is_empty() {
        return None;
    }
    Some(PrhPattern::Literal(raw.to_string()))
}

/// Recognize a `/source/flags` JS-style regex literal. Returns `None` when `raw` is not a regex
/// literal (no closing slash, an empty source, or trailing characters that are not all valid JS
/// regex flags), so the caller falls back to a literal pattern.
fn parse_regex_literal(raw: &str) -> Option<PrhPattern> {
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
    Some(PrhPattern::Regex {
        source: source.to_string(),
        ignore_case: flags.contains('i'),
        multiline: flags.contains('m'),
    })
}

/// Derive a regex source from a shorthand rule's `expected` spelling.
///
/// ASCII and full-width Latin letters/digits expand to a character class covering case and
/// half-width/full-width variants (e.g. `C` -> `[CcＣｃ]`, `1` -> `[1１]`); every other character
/// is escaped for regex use. Returns `None` when `expected` contains no such alphanumeric
/// character, since there is nothing meaningful to match.
fn derive_pattern_from_expected(expected: &str) -> Option<String> {
    let mut source = String::new();
    let mut has_alphanumeric = false;
    for c in expected.chars() {
        if let Some(base) = alphanumeric_base(c) {
            has_alphanumeric = true;
            push_alphanumeric_class(&mut source, base);
        } else {
            push_regex_escaped(&mut source, c);
        }
    }
    has_alphanumeric.then_some(source)
}

/// Map an ASCII or full-width Latin letter/digit to its ASCII base character.
fn alphanumeric_base(c: char) -> Option<char> {
    if c.is_ascii_alphanumeric() {
        return Some(c);
    }
    let code = c as u32;
    match code {
        0xFF10..=0xFF19 | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A => char::from_u32(code - 0xFEE0),
        _ => None,
    }
}

/// Append a regex character class matching case and width variants of an ASCII alphanumeric base.
fn push_alphanumeric_class(out: &mut String, base: char) {
    if base.is_ascii_digit() {
        out.push('[');
        out.push(base);
        if let Some(full) = fullwidth_ascii(base) {
            out.push(full);
        }
        out.push(']');
        return;
    }
    let upper = base.to_ascii_uppercase();
    let lower = base.to_ascii_lowercase();
    out.push('[');
    out.push(upper);
    out.push(lower);
    if let Some(full) = fullwidth_ascii(upper) {
        out.push(full);
    }
    if let Some(full) = fullwidth_ascii(lower) {
        out.push(full);
    }
    out.push(']');
}

/// Map an ASCII character to its full-width form (U+FF01..=U+FF5E).
fn fullwidth_ascii(c: char) -> Option<char> {
    if c.is_ascii() {
        char::from_u32(c as u32 + 0xFEE0)
    } else {
        None
    }
}

/// Append `c` to `out`, escaping regex metacharacters.
fn push_regex_escaped(out: &mut String, c: char) {
    if matches!(
        c,
        '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
    ) {
        out.push('\\');
    }
    out.push(c);
}

/// Whether `expected` starts or ends with an ASCII alphanumeric character.
fn has_ascii_alnum_edge(expected: &str) -> bool {
    expected
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        || expected
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(s: &str) -> PrhPattern {
        PrhPattern::Literal(s.to_string())
    }

    fn regex(source: &str, ignore_case: bool, multiline: bool) -> PrhPattern {
        PrhPattern::Regex {
            source: source.to_string(),
            ignore_case,
            multiline,
        }
    }

    #[test]
    fn parses_version_imports_and_a_literal_patterns_rule() {
        let doc = parse_prh(
            "version: 1\n\
             imports:\n\
             \x20 - ./common.yml\n\
             rules:\n\
             \x20 - expected: ハードウェア\n\
             \x20   patterns:\n\
             \x20     - ハードウエア\n\
             \x20     - ハードウエアー\n",
        )
        .expect("parses");
        assert_eq!(doc.version, Some(1));
        assert_eq!(
            doc.imports,
            vec![PrhImport {
                path: "./common.yml".to_string(),
                disable_imports: false,
                ignore_rules: Vec::new(),
            }]
        );
        assert_eq!(doc.rules.len(), 1);
        assert_eq!(doc.rules[0].expected, "ハードウェア");
        assert_eq!(
            doc.rules[0].patterns,
            vec![lit("ハードウエア"), lit("ハードウエアー")]
        );
        assert!(!doc.rules[0].derived_from_expected);
    }

    #[test]
    fn accepts_a_single_string_pattern() {
        let doc = parse_prh("rules:\n  - expected: JavaScript\n    pattern: Javascript\n")
            .expect("parses");
        assert_eq!(doc.rules.len(), 1);
        assert_eq!(doc.rules[0].patterns, vec![lit("Javascript")]);
    }

    #[test]
    fn classifies_a_regex_pattern_with_capture_template() {
        // The canonical prh form: a /regex/ pattern with an `expected` replacement template.
        let doc = parse_prh("rules:\n  - expected: （$1）\n    pattern: /\\(([^)]+)\\)/\n")
            .expect("parses");
        assert_eq!(doc.rules[0].expected, "（$1）");
        assert_eq!(
            doc.rules[0].patterns,
            vec![regex("\\(([^)]+)\\)", false, false)]
        );
    }

    #[test]
    fn honors_the_i_and_m_regex_flags() {
        let doc = parse_prh("rules:\n  - expected: X\n    pattern: /foo/im\n").expect("parses");
        assert_eq!(doc.rules[0].patterns, vec![regex("foo", true, true)]);
    }

    #[test]
    fn a_literal_with_slashes_is_not_a_regex() {
        // `/usr/bin` has trailing `bin`, which are not all valid JS regex flags → it stays literal.
        let doc = parse_prh("rules:\n  - expected: X\n    pattern: /usr/bin\n").expect("parses");
        assert_eq!(doc.rules[0].patterns, vec![lit("/usr/bin")]);
    }

    #[test]
    fn merges_pattern_and_patterns() {
        let doc = parse_prh(
            "rules:\n  - expected: E\n    pattern: a\n    patterns:\n      - b\n      - c\n",
        )
        .expect("parses");
        assert_eq!(doc.rules[0].patterns, vec![lit("a"), lit("b"), lit("c")]);
    }

    #[test]
    fn parses_extended_rule_fields() {
        let doc = parse_prh(
            "rules:\n  - expected: jQuery\n    pattern: jquery\n    \
             regexpMustEmpty: $1\n    options:\n      wordBoundary: true\n    \
             prh: use jQuery\n    \
             specs:\n      - from: jquery\n        to: jQuery\n",
        )
        .expect("parses");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        assert_eq!(rule.expected, "jQuery");
        assert_eq!(rule.patterns, vec![lit("jquery")]);
        assert_eq!(rule.word_boundary, Some(true));
        assert_eq!(rule.regexp_must_empty.as_deref(), Some("$1"));
        assert_eq!(rule.prh.as_deref(), Some("use jQuery"));
        assert_eq!(
            rule.specs,
            vec![PrhSpec {
                from: "jquery".to_string(),
                to: "jQuery".to_string(),
            }]
        );
        assert!(!rule.derived_from_expected);
    }

    #[test]
    fn parses_string_only_rule_and_derives_a_pattern() {
        let doc = parse_prh("rules:\n  - Cookie\n").expect("parses");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        assert_eq!(rule.expected, "Cookie");
        assert!(rule.derived_from_expected);
        assert_eq!(
            rule.patterns,
            vec![regex(
                "[CcＣｃ][OoＯｏ][OoＯｏ][KkＫｋ][IiＩｉ][EeＥｅ]",
                false,
                false
            )]
        );
        assert_eq!(rule.word_boundary, Some(true));
    }

    #[test]
    fn expected_only_rule_derives_width_and_case_variants() {
        let doc = parse_prh("rules:\n  - expected: Ｃｏｏｋｉｅ１\n").expect("parses");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        assert_eq!(rule.expected, "Ｃｏｏｋｉｅ１");
        assert!(rule.derived_from_expected);
        assert_eq!(
            rule.patterns,
            vec![regex(
                "[CcＣｃ][OoＯｏ][OoＯｏ][KkＫｋ][IiＩｉ][EeＥｅ][1１]",
                false,
                false
            )]
        );
        // The first/last characters are full-width, not ASCII alphanumeric → no default boundary.
        assert_eq!(rule.word_boundary, None);
    }

    #[test]
    fn derives_escaped_literals_and_respects_explicit_word_boundary() {
        let doc = parse_prh(
            "rules:\n  - expected: C++\n  - expected: A\n    options:\n      wordBoundary: false\n",
        )
        .expect("parses");
        assert_eq!(doc.rules.len(), 2);
        assert_eq!(
            doc.rules[0].patterns,
            vec![regex("[CcＣｃ]\\+\\+", false, false)]
        );
        assert_eq!(doc.rules[0].word_boundary, Some(true));
        assert_eq!(doc.rules[1].word_boundary, Some(false));
    }

    #[test]
    fn drops_an_expected_only_rule_without_ascii_alnum() {
        // Pure kana/kanji has nothing to derive a meaningful case/width-insensitive pattern from.
        let doc = parse_prh("rules:\n  - expected: サーバー\n").expect("parses");
        assert!(doc.rules.is_empty());
    }

    #[test]
    fn parses_object_form_imports() {
        let doc = parse_prh(
            "imports:\n\
             \x20 - ./plain.yml\n\
             \x20 - path: ./with-options.yml\n\
             \x20   disableImports: true\n\
             \x20   ignoreRules:\n\
             \x20     - pattern: /foo/\n\
             \x20       expected: Foo\n\
             \x20     - expected: Bar\n\
             rules: []\n",
        )
        .expect("parses");
        assert_eq!(
            doc.imports,
            vec![
                PrhImport {
                    path: "./plain.yml".to_string(),
                    disable_imports: false,
                    ignore_rules: Vec::new(),
                },
                PrhImport {
                    path: "./with-options.yml".to_string(),
                    disable_imports: true,
                    ignore_rules: vec![
                        PrhIgnoreRule {
                            pattern: Some("/foo/".to_string()),
                            expected: Some("Foo".to_string()),
                        },
                        PrhIgnoreRule {
                            pattern: None,
                            expected: Some("Bar".to_string()),
                        },
                    ],
                },
            ]
        );
    }

    #[test]
    fn parse_pattern_str_classifies_regex_and_literal() {
        assert_eq!(
            parse_prh_pattern_str("/foo/i"),
            Some(regex("foo", true, false))
        );
        assert_eq!(parse_prh_pattern_str("Cookie"), Some(lit("Cookie")));
        assert_eq!(parse_prh_pattern_str(""), None);
    }

    #[test]
    fn empty_or_whitespace_is_an_empty_dictionary() {
        assert_eq!(parse_prh("").expect("parses"), PrhDictionary::default());
        assert_eq!(
            parse_prh("  \n\t").expect("parses"),
            PrhDictionary::default()
        );
    }

    #[test]
    fn version_may_be_absent() {
        let doc = parse_prh("rules:\n  - expected: E\n    pattern: p\n").expect("parses");
        assert_eq!(doc.version, None);
    }

    #[test]
    fn malformed_yaml_is_an_error() {
        assert!(matches!(
            parse_prh("rules: [unterminated\n"),
            Err(PrhError::Parse(_))
        ));
    }

    #[test]
    fn yaml_anchors_are_rejected() {
        // Alias-expansion DoS defense, matching the config loader.
        let bomb = "rules: &a\n  - expected: E\n    pattern: p\nmore: *a\n";
        assert!(matches!(parse_prh(bomb), Err(PrhError::Parse(_))));
    }

    #[test]
    fn an_empty_regex_source_falls_back_to_literal() {
        // `//` has an empty source → not a regex; kept as the literal `//`.
        let doc = parse_prh("rules:\n  - expected: E\n    pattern: //\n").expect("parses");
        assert_eq!(doc.rules[0].patterns, vec![lit("//")]);
    }

    #[test]
    fn parse_term_dictionary_parses_yaml() {
        let doc = parse_term_dictionary(
            "version: 1\n\
             imports:\n\
             \x20 - ./base.yml\n\
             terms:\n\
             \x20 - expected: JavaScript\n\
             \x20   patterns:\n\
             \x20     - Javascript\n\
             \x20   regexPatterns:\n\
             \x20     - source: java-script\n\
             \x20       ignoreCase: true\n\
             \x20       multiline: true\n\
             \x20   allow:\n\
             \x20     - 「Javascript」\n\
             \x20   wordBoundary: true\n\
             \x20   regexpMustEmpty: $1\n\
             \x20   message: please use JavaScript\n\
             \x20   autofix: false\n\
             \x20   specs:\n\
             \x20     - from: Javascript\n\
             \x20       to: JavaScript\n",
            false,
        )
        .expect("parses");
        assert_eq!(doc.version, Some(1));
        assert_eq!(doc.imports, vec!["./base.yml".to_string()]);
        assert_eq!(doc.terms.len(), 1);
        assert_eq!(
            doc.terms[0],
            TermEntry {
                expected: "JavaScript".to_string(),
                patterns: vec!["Javascript".to_string()],
                regex_patterns: vec![TermRegexPattern {
                    source: "java-script".to_string(),
                    ignore_case: true,
                    multiline: true,
                }],
                allow: vec!["「Javascript」".to_string()],
                word_boundary: true,
                regexp_must_empty: Some("$1".to_string()),
                message: Some("please use JavaScript".to_string()),
                autofix: false,
                specs: vec![PrhSpec {
                    from: "Javascript".to_string(),
                    to: "JavaScript".to_string(),
                }],
            }
        );
    }

    #[test]
    fn parse_term_dictionary_parses_jsonc_and_defaults_autofix() {
        let doc = parse_term_dictionary(
            "\u{feff}{\n\
             \x20 // a comment\n\
             \x20 \"terms\": [\n\
             \x20   {\n\
             \x20     \"expected\": \"Cookie\",\n\
             \x20     \"patterns\": [\"cookie\",],\n\
             \x20   },\n\
             \x20 ],\n\
             }\n",
            true,
        )
        .expect("parses");
        assert_eq!(doc.terms.len(), 1);
        assert_eq!(doc.terms[0].expected, "Cookie");
        assert_eq!(doc.terms[0].patterns, vec!["cookie".to_string()]);
        assert!(doc.terms[0].autofix);
        assert!(!doc.terms[0].word_boundary);
    }

    #[test]
    fn parse_term_dictionary_rejects_yaml_anchors_and_empty_is_default() {
        assert_eq!(
            parse_term_dictionary("  \n", false).expect("parses"),
            TermDictionary::default()
        );
        let bomb = "terms: &a\n  - expected: E\nmore: *a\n";
        assert!(matches!(
            parse_term_dictionary(bomb, false),
            Err(PrhError::Parse(_))
        ));
        assert!(matches!(
            parse_term_dictionary("{ nope", true),
            Err(PrhError::Parse(_))
        ));
    }

    #[test]
    fn converts_prh_dictionary_to_term_dictionary() {
        let doc = parse_prh(
            "version: 1\n\
             imports:\n\
             \x20 - ./base.yml\n\
             rules:\n\
             \x20 - expected: JavaScript\n\
             \x20   pattern: Javascript\n\
             \x20   prh: use JavaScript\n\
             \x20   options:\n\
             \x20     wordBoundary: true\n\
             \x20   regexpMustEmpty: $1\n\
             \x20   specs:\n\
             \x20     - from: Javascript\n\
             \x20       to: JavaScript\n\
             \x20 - expected: （$1）\n\
             \x20   pattern: /\\(([^)]+)\\)/\n",
        )
        .expect("parses");
        let terms = prh_to_term_dictionary(&doc);
        assert_eq!(terms.version, Some(1));
        assert_eq!(terms.imports, vec!["./base.yml".to_string()]);
        assert_eq!(terms.terms.len(), 2);
        assert_eq!(
            terms.terms[0],
            TermEntry {
                expected: "JavaScript".to_string(),
                patterns: vec!["Javascript".to_string()],
                regex_patterns: Vec::new(),
                allow: Vec::new(),
                word_boundary: true,
                regexp_must_empty: Some("$1".to_string()),
                message: Some("use JavaScript".to_string()),
                autofix: true,
                specs: vec![PrhSpec {
                    from: "Javascript".to_string(),
                    to: "JavaScript".to_string(),
                }],
            }
        );
        assert_eq!(terms.terms[1].regex_patterns.len(), 1);
        assert_eq!(terms.terms[1].regex_patterns[0].source, "\\(([^)]+)\\)");
    }
}
