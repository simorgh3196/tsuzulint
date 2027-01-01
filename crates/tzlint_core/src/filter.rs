//! Diagnostic filtering over an archived AST.
//!
//! [`apply_filters`] is the single post-lint filtering pass applied by the shared document
//! dispatch (`lint_document`) after native rules and plugins have produced diagnostics. It
//! supports three independent mechanisms, configured through [`FilterConfig`]:
//!
//! - **Comments** (`filters.comments`, on by default): inline HTML comment directives such as
//!   `<!-- tzlint-disable -->`, `<!-- tzlint-enable max-ten -->`, `<!-- tzlint-disable-line -->`,
//!   and `<!-- tzlint-disable-next-line -->` (plus the `textlint-*` spellings). The scanner reads
//!   only AST `HTML` nodes, so directive-looking text inside fenced or inline code blocks is never
//!   interpreted.
//! - **Node types** (`filters.node-types`): suppress diagnostics contained in a node whose kind is
//!   listed (e.g. `blockquote`, `code`, `link`).
//! - **Allowlist** (`filters.allowlist`): suppress diagnostics overlapping a literal substring or
//!   a `/source/flags` regular-expression match in `ast.text`.
//!
//! Filtering happens before any BOM or cell-offset rebasing (the spans are still in `ast.text`
//! coordinates), and because `fix`/`try_fix` drive `lint_document`, suppressed diagnostics are
//! never autofixed.

use tzlint_ast::{ArchivedAst, NodeId, NodeKind, Span};
use tzlint_pdk::Diagnostic;

use crate::config::FilterConfig;

/// Maximum number of backtracking steps the `fancy-regex` fallback may take while matching an
/// allowlist pattern. A pathological pattern stops matching cleanly instead of hanging.
const FANCY_BACKTRACK_LIMIT: usize = 100_000;

/// The JavaScript regular-expression flags a `/source/flags` pattern may carry after the closing
/// slash. Only `i`, `m`, and `s` change matching; the rest are accepted so a real JS regex is
/// recognized.
const JS_REGEX_FLAGS: &str = "dgimsuvy";

/// Resolves a rule id or alias (such as `MD001`) to its canonical rule id.
pub type RuleIdResolver = fn(&str) -> &str;

/// Identity rule-id resolver used when no alias table is wired.
#[must_use]
pub fn identity_rule_id(id: &str) -> &str {
    id
}

/// Precompiled filter configuration.
///
/// [`CompiledFilterConfig::new`] compiles every `/source/flags` allowlist regex once, so the
/// shared document dispatch can reuse the compiled matchers across every file and CSV/TSV cell
/// instead of recompiling them for each document or cell.
pub struct CompiledFilterConfig {
    config: FilterConfig,
    allow_matchers: Vec<AllowMatcher>,
}

impl CompiledFilterConfig {
    /// Precompile `config.allowlist` into reusable matchers.
    #[must_use]
    pub fn new(config: &FilterConfig) -> Self {
        let allow_matchers = config
            .allowlist
            .iter()
            .filter_map(|entry| compile_allowlist_entry(entry))
            .collect();
        Self {
            config: config.clone(),
            allow_matchers,
        }
    }

    /// The filter settings these compiled matchers were built from.
    #[must_use]
    pub fn config(&self) -> &FilterConfig {
        &self.config
    }
}

/// Filter `diagnostics` in place according to `config` and the text/AST of `ast`.
///
/// Returns immediately when there are no diagnostics. All span comparisons are in `ast.text`
/// (pre-BOM-rebase, pre-cell-offset) coordinates.
pub fn apply_filters(ast: &ArchivedAst, config: &FilterConfig, diagnostics: &mut Vec<Diagnostic>) {
    let compiled = CompiledFilterConfig::new(config);
    apply_compiled_filters_with_resolver(ast, &compiled, identity_rule_id, diagnostics);
}

/// Filter `diagnostics` in place, canonicalizing comment directive rule names through
/// `resolve_rule_id` (e.g. `MD001` → `heading-increment`).
pub fn apply_filters_with_resolver(
    ast: &ArchivedAst,
    config: &FilterConfig,
    resolve_rule_id: RuleIdResolver,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let compiled = CompiledFilterConfig::new(config);
    apply_compiled_filters_with_resolver(ast, &compiled, resolve_rule_id, diagnostics);
}

/// Filter `diagnostics` in place using precompiled allowlist matchers, canonicalizing comment
/// directive rule names through `resolve_rule_id` (e.g. `MD001` → `heading-increment`).
pub fn apply_compiled_filters_with_resolver(
    ast: &ArchivedAst,
    compiled: &CompiledFilterConfig,
    resolve_rule_id: RuleIdResolver,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if diagnostics.is_empty() {
        return;
    }

    let config = compiled.config();
    let comments = config.comments.then(|| CommentRules::from_ast(ast));
    let node_spans = if config.node_types.is_empty() {
        Vec::new()
    } else {
        collect_node_spans(ast, &config.node_types)
    };
    let allow_spans = if compiled.allow_matchers.is_empty() {
        Vec::new()
    } else {
        collect_allowlist_spans(ast.text(), &compiled.allow_matchers)
    };

    diagnostics.retain(|diagnostic| {
        !suppressed_by_comments(diagnostic, comments.as_ref(), resolve_rule_id)
            && !suppressed_by_node_spans(diagnostic.span, &node_spans)
            && !suppressed_by_allowlist(diagnostic.span, &allow_spans)
    });
}

// ── Comments filter ───────────────────────────────────────────────────────────────────────────

/// A parsed inline HTML comment directive.
struct CommentRules {
    /// Cumulative disable/enable events in source order.
    events: Vec<RangeEvent>,
    /// Line-scoped directives (`-line` and `-next-line`) with their resolved target line.
    line_directives: Vec<LineDirective>,
    /// Line-start index over `ast.text` for resolving comment/diagnostic line numbers.
    lines: LineIndexLite,
}

struct RangeEvent {
    /// Byte offset at which the directive takes effect (the end of the HTML comment).
    at: usize,
    kind: RangeEventKind,
}

enum RangeEventKind {
    Disable(Vec<String>),
    Enable(Vec<String>),
}

struct LineDirective {
    /// Zero-based target line index.
    line: usize,
    /// Rule filters; empty means all rules.
    rules: Vec<String>,
}

impl CommentRules {
    fn from_ast(ast: &ArchivedAst) -> Self {
        let text = ast.text();
        let lines = LineIndexLite::new(text);
        let mut html_spans: Vec<Span> = Vec::new();
        for index in 0..ast.len() {
            let Ok(raw_id) = u32::try_from(index) else {
                break;
            };
            let Some(node) = ast.node(NodeId(raw_id)) else {
                continue;
            };
            if node.kind() == NodeKind::HTML {
                html_spans.push(node.span());
            }
        }
        html_spans.sort_by_key(|span| (span.start, span.end));

        let mut events = Vec::new();
        let mut line_directives = Vec::new();
        for span in html_spans {
            let start = span.start as usize;
            let Some(html) = text.get(start..span.end as usize) else {
                continue;
            };
            let mut cursor = 0usize;
            while let Some(open_rel) = html.get(cursor..).and_then(|rest| rest.find("<!--")) {
                let open = cursor + open_rel;
                let body_start = open + 4;
                let Some(close_rel) = html.get(body_start..).and_then(|rest| rest.find("-->"))
                else {
                    break;
                };
                let body_end = body_start + close_rel;
                let comment_end = body_end + 3;
                cursor = comment_end;

                let Some(body) = html.get(body_start..body_end) else {
                    continue;
                };
                let Some((kind, rules)) = parse_directive(body) else {
                    continue;
                };
                let comment_start_abs = start.saturating_add(open);
                let comment_end_abs = start.saturating_add(comment_end);
                match kind {
                    DirectiveKind::Disable => events.push(RangeEvent {
                        at: comment_end_abs,
                        kind: RangeEventKind::Disable(rules),
                    }),
                    DirectiveKind::Enable => events.push(RangeEvent {
                        at: comment_end_abs,
                        kind: RangeEventKind::Enable(rules),
                    }),
                    DirectiveKind::DisableLine => line_directives.push(LineDirective {
                        line: lines.line_of(comment_start_abs),
                        rules,
                    }),
                    DirectiveKind::DisableNextLine => line_directives.push(LineDirective {
                        line: lines.line_of(comment_end_abs).saturating_add(1),
                        rules,
                    }),
                }
            }
        }

        Self {
            events,
            line_directives,
            lines,
        }
    }
}

#[derive(Clone, Copy)]
enum DirectiveKind {
    Disable,
    Enable,
    DisableLine,
    DisableNextLine,
}

/// Parse an HTML comment body into a directive kind and rule filter list. Returns `None` when the
/// body is not a recognized directive. Text after `--` is treated as an explanatory note.
fn parse_directive(body: &str) -> Option<(DirectiveKind, Vec<String>)> {
    let directive_text = body.split_once("--").map_or(body, |(before, _)| before);
    let mut tokens = directive_text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|token| !token.is_empty());
    let name = tokens.next()?;
    let kind = match name {
        "tzlint-disable" | "textlint-disable" => DirectiveKind::Disable,
        "tzlint-enable" | "textlint-enable" => DirectiveKind::Enable,
        "tzlint-disable-line" | "textlint-disable-line" => DirectiveKind::DisableLine,
        "tzlint-disable-next-line" | "textlint-disable-next-line" => DirectiveKind::DisableNextLine,
        _ => return None,
    };
    Some((kind, tokens.map(str::to_string).collect()))
}

fn suppressed_by_comments(
    diagnostic: &Diagnostic,
    comments: Option<&CommentRules>,
    resolve_rule_id: RuleIdResolver,
) -> bool {
    let Some(comments) = comments else {
        return false;
    };
    let rule_id = resolve_rule_id(diagnostic.rule_id.as_str());
    let position = diagnostic.span.start as usize;

    // Line-scoped directives: `-line` matches the comment's own line, `-next-line` the line after
    // the comment ends.
    let diagnostic_line = comments.lines.line_of(position);
    if comments.line_directives.iter().any(|directive| {
        directive.line == diagnostic_line && rules_match(&directive.rules, rule_id, resolve_rule_id)
    }) {
        return true;
    }

    // Range directives: replay events in source order against the actual diagnostic `rule_id`.
    // Evaluating each event directly against `rule_id` prevents a built-in rule's `enable`
    // directive from clearing a namespaced plugin rule's `disable` directive (e.g.
    // `disable acme/heading-increment` followed by `enable heading-increment`).
    let mut disabled = false;
    for event in &comments.events {
        if event.at > position {
            break;
        }
        match &event.kind {
            RangeEventKind::Disable(rules) => {
                if rules_match(rules, rule_id, resolve_rule_id) {
                    disabled = true;
                }
            }
            RangeEventKind::Enable(rules) => {
                if rules_match(rules, rule_id, resolve_rule_id) {
                    disabled = false;
                }
            }
        }
    }
    disabled
}

fn rules_match(rules: &[String], rule_id: &str, resolve_rule_id: RuleIdResolver) -> bool {
    rules.is_empty()
        || rules
            .iter()
            .any(|rule| rule_filter_matches(rule, rule_id, resolve_rule_id))
}

/// Whether a configured rule filter matches a diagnostic's canonical rule id.
///
/// Exact matches (after alias resolution) always win. A textlint preset-qualified filter
/// (containing `/`, e.g. `ja-technical-writing/max-ten`) also matches a built-in rule whose id has
/// no `/` when the resolved final path segment is equal. Plugin rule ids contain `/` and therefore
/// require an exact match.
fn rule_filter_matches(filter: &str, rule_id: &str, resolve_rule_id: RuleIdResolver) -> bool {
    if filter == rule_id || resolve_rule_id(filter) == rule_id {
        return true;
    }
    if filter.contains('/') && !rule_id.contains('/') {
        return filter
            .rsplit_once('/')
            .is_some_and(|(_, suffix)| suffix == rule_id || resolve_rule_id(suffix) == rule_id);
    }
    false
}

/// Line-start table supporting `\n`, `\r\n`, and `\r` newlines.
struct LineIndexLite {
    starts: Vec<usize>,
}

impl LineIndexLite {
    fn new(text: &str) -> Self {
        let mut starts = vec![0usize];
        let bytes = text.as_bytes();
        let mut index = 0usize;
        while let Some(&byte) = bytes.get(index) {
            match byte {
                b'\r' => {
                    if bytes.get(index + 1) == Some(&b'\n') {
                        index += 2;
                    } else {
                        index += 1;
                    }
                    starts.push(index);
                }
                b'\n' => {
                    index += 1;
                    starts.push(index);
                }
                _ => index += 1,
            }
        }
        Self { starts }
    }

    fn line_of(&self, offset: usize) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(index) => index,
            Err(index) => index.saturating_sub(1),
        }
    }
}

// ── Node-kind filter ──────────────────────────────────────────────────────────────────────────

fn collect_node_spans(ast: &ArchivedAst, kinds: &[NodeKind]) -> Vec<Span> {
    let mut spans = Vec::new();
    for index in 0..ast.len() {
        let Ok(raw_id) = u32::try_from(index) else {
            break;
        };
        let Some(node) = ast.node(NodeId(raw_id)) else {
            continue;
        };
        if kinds.contains(&node.kind()) {
            spans.push(node.span());
        }
    }
    spans
}

fn suppressed_by_node_spans(span: Span, node_spans: &[Span]) -> bool {
    node_spans.iter().any(|node| {
        if span.start == span.end {
            node.start <= span.start && span.start <= node.end
        } else {
            node.start <= span.start && span.end <= node.end
        }
    })
}

// ── Allowlist filter ──────────────────────────────────────────────────────────────────────────

enum AllowMatcher {
    Literal(String),
    Linear(regex::Regex),
    Fancy(fancy_regex::Regex),
}

/// Return every `/source/flags` regex entry in `allowlist` that fails to compile on both the
/// linear `regex` engine and the bounded `fancy-regex` fallback.
///
/// Literal entries (and strings that are not valid `/source/flags` regex literals) are never
/// reported. Returned slices borrow the original allowlist entries so callers can echo them in
/// diagnostics.
#[must_use]
pub fn invalid_allowlist_patterns(allowlist: &[String]) -> Vec<&str> {
    allowlist
        .iter()
        .filter(|entry| is_invalid_allowlist_regex(entry))
        .map(String::as_str)
        .collect()
}

fn is_invalid_allowlist_regex(raw: &str) -> bool {
    let Some((source, flags)) = split_regex_literal(raw) else {
        return false;
    };
    let pattern = regex_pattern_string(source, flags);
    compile_allowlist_regex(&pattern).is_none()
}

fn compile_allowlist_entry(raw: &str) -> Option<AllowMatcher> {
    if let Some((source, flags)) = split_regex_literal(raw) {
        let pattern = regex_pattern_string(source, flags);
        return compile_allowlist_regex(&pattern);
    }
    if raw.is_empty() {
        None
    } else {
        Some(AllowMatcher::Literal(raw.to_string()))
    }
}

fn compile_allowlist_regex(pattern: &str) -> Option<AllowMatcher> {
    if let Ok(regex) = regex::Regex::new(pattern) {
        return Some(AllowMatcher::Linear(regex));
    }
    fancy_regex::RegexBuilder::new(pattern)
        .backtrack_limit(FANCY_BACKTRACK_LIMIT)
        .build()
        .ok()
        .map(AllowMatcher::Fancy)
}

/// Split a `/source/flags` JS-style regex literal into its source and flags, or `None` when the
/// string is not a valid regex literal (no closing slash, empty source, or invalid flags).
fn split_regex_literal(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix('/')?;
    let close = rest.rfind('/')?;
    let source = rest.get(..close)?;
    let flags = rest.get(close + 1..)?;
    if source.is_empty() || !flags.chars().all(|c| JS_REGEX_FLAGS.contains(c)) {
        return None;
    }
    Some((source, flags))
}

fn regex_pattern_string(source: &str, flags: &str) -> String {
    let mut inline = String::new();
    for flag in ['i', 'm', 's'] {
        if flags.contains(flag) {
            inline.push(flag);
        }
    }
    if inline.is_empty() {
        source.to_string()
    } else {
        format!("(?{inline}){source}")
    }
}

fn collect_allowlist_spans(text: &str, matchers: &[AllowMatcher]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for matcher in matchers {
        match matcher {
            AllowMatcher::Literal(literal) => {
                let mut cursor = 0usize;
                while let Some(relative) = text.get(cursor..).and_then(|rest| rest.find(literal)) {
                    let start = cursor + relative;
                    let end = start + literal.len();
                    spans.push((start, end));
                    if end <= start {
                        break;
                    }
                    cursor = end;
                }
            }
            AllowMatcher::Linear(regex) => {
                for matched in regex.find_iter(text) {
                    // Zero-width matches would suppress diagnostics anywhere across the document,
                    // so only non-empty allowlist spans suppress.
                    if matched.start() < matched.end() {
                        spans.push((matched.start(), matched.end()));
                    }
                }
            }
            AllowMatcher::Fancy(regex) => {
                for result in regex.find_iter(text) {
                    match result {
                        Ok(matched) if matched.start() < matched.end() => {
                            spans.push((matched.start(), matched.end()));
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
        }
    }
    spans
}

fn suppressed_by_allowlist(span: Span, allow_spans: &[(usize, usize)]) -> bool {
    let start = span.start as usize;
    let end = span.end as usize;
    allow_spans.iter().any(|&(allow_start, allow_end)| {
        if start == end {
            allow_start <= start && start <= allow_end
        } else {
            (allow_start <= start && end <= allow_end) || (allow_start < end && start < allow_end)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FilterConfig;
    use tzlint_pdk::Severity;

    fn span_of(source: &str, needle: &str) -> Span {
        let start = source.find(needle).expect("needle present");
        Span::new(start as u32, (start + needle.len()) as u32)
    }

    fn diag(rule: &str, span: Span) -> Diagnostic {
        Diagnostic::new(rule, Severity::Warning, span, "message")
    }

    fn run(source: &str, filters: &FilterConfig, diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
        let ast = crate::parse(source).expect("parse");
        let bytes = tzlint_ast::to_archive(&ast).expect("archive");
        let archived = tzlint_ast::access(&bytes).expect("access");
        let mut out = diagnostics;
        apply_filters(archived, filters, &mut out);
        out
    }

    fn rule_ids(diagnostics: &[Diagnostic]) -> Vec<&str> {
        diagnostics.iter().map(|d| d.rule_id.as_str()).collect()
    }

    #[test]
    fn empty_diagnostics_short_circuits() {
        let filters = FilterConfig::default();
        let mut diagnostics = Vec::new();
        run(
            "<!-- tzlint-disable -->\nfoo\n",
            &filters,
            diagnostics.clone(),
        );
        // Also exercise the vector form directly.
        let ast = crate::parse("foo").expect("parse");
        let bytes = tzlint_ast::to_archive(&ast).expect("archive");
        let archived = tzlint_ast::access(&bytes).expect("access");
        apply_filters(archived, &filters, &mut diagnostics);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn disable_all_and_enable_all_toggle_a_region() {
        let source = "<!-- tzlint-disable -->\nfoo\n\n<!-- tzlint-enable -->\nbar\n";
        let foo = span_of(source, "foo");
        let bar = span_of(source, "bar");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![diag("any-rule", foo), diag("any-rule", bar)],
        );
        assert_eq!(rule_ids(&out), vec!["any-rule"]);
        assert_eq!(out[0].span, bar);
    }

    #[test]
    fn rule_specific_disable_and_enable_apply_only_to_matching_rule() {
        let source =
            "<!-- tzlint-disable max-ten -->\nfoo\n\n<!-- tzlint-enable max-ten -->\nbar\n";
        let foo = span_of(source, "foo");
        let bar = span_of(source, "bar");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![
                diag("max-ten", foo),
                diag("sentence-length", foo),
                diag("max-ten", bar),
            ],
        );
        assert_eq!(
            rule_ids(&out),
            vec!["sentence-length", "max-ten"],
            "only max-ten inside the disabled range is suppressed"
        );
        assert_eq!(out[0].span, foo);
        assert_eq!(out[1].span, bar);
    }

    #[test]
    fn textlint_spellings_and_preset_prefix_match_builtin_rules() {
        let source = "<!-- textlint-disable ja-technical-writing/max-ten -->\nfoo\n";
        let foo = span_of(source, "foo");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![
                diag("max-ten", foo),
                diag("sentence-length", foo),
                diag("acme/max-ten", foo),
            ],
        );
        assert_eq!(
            rule_ids(&out),
            vec!["sentence-length", "acme/max-ten"],
            "preset prefix suppresses the built-in rule but not a plugin with a slash id"
        );
    }

    #[test]
    fn textlint_enable_all_and_rule_list_separators() {
        let source = "<!-- tzlint-disable max-ten, sentence-length -->\nxx\n\n<!-- textlint-enable -->\nyy\n";
        let x = span_of(source, "xx");
        let y = span_of(source, "yy");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![
                diag("max-ten", x),
                diag("sentence-length", x),
                diag("max-ten", y),
            ],
        );
        assert_eq!(rule_ids(&out), vec!["max-ten"]);
        assert_eq!(out[0].span, y);
    }

    #[test]
    fn explanation_after_double_dash_is_ignored() {
        let source = "<!-- tzlint-disable max-ten -- long explanation with words -->\nfoo\n";
        let foo = span_of(source, "foo");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![diag("max-ten", foo), diag("sentence-length", foo)],
        );
        assert_eq!(rule_ids(&out), vec!["sentence-length"]);
    }

    #[test]
    fn disable_line_suppresses_same_line_only() {
        let source = "foo <!-- tzlint-disable-line max-ten -->\nbar\n";
        let foo = span_of(source, "foo");
        let bar = span_of(source, "bar");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![
                diag("max-ten", foo),
                diag("sentence-length", foo),
                diag("max-ten", bar),
            ],
        );
        assert_eq!(rule_ids(&out), vec!["sentence-length", "max-ten"]);
        assert_eq!(out[0].span, foo);
        assert_eq!(out[1].span, bar);
    }

    #[test]
    fn disable_next_line_suppresses_following_line_only() {
        let source = "<!-- tzlint-disable-next-line max-ten -->\nfoo\nbar\n";
        let foo = span_of(source, "foo");
        let bar = span_of(source, "bar");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![diag("max-ten", foo), diag("max-ten", bar)],
        );
        assert_eq!(rule_ids(&out), vec!["max-ten"]);
        assert_eq!(out[0].span, bar);
    }

    #[test]
    fn disable_next_line_empty_rule_list_suppresses_all_rules() {
        let source = "<!-- tzlint-disable-next-line -->\nfoo\nbar\n";
        let foo = span_of(source, "foo");
        let bar = span_of(source, "bar");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![diag("one", foo), diag("two", bar)],
        );
        assert_eq!(rule_ids(&out), vec!["two"]);
    }

    #[test]
    fn line_directives_support_crlf_and_cr_newlines() {
        for source in [
            "<!-- tzlint-disable-next-line max-ten -->\r\nfoo\r\nbar\r\n",
            "<!-- tzlint-disable-next-line max-ten -->\rfoo\rbar\r",
        ] {
            let foo = span_of(source, "foo");
            let bar = span_of(source, "bar");
            let out = run(
                source,
                &FilterConfig::default(),
                vec![diag("max-ten", foo), diag("max-ten", bar)],
            );
            assert_eq!(rule_ids(&out), vec!["max-ten"], "source: {source:?}");
            assert_eq!(out[0].span, bar);
        }
    }

    #[test]
    fn comments_inside_fenced_or_inline_code_are_not_directives() {
        let source = "```\n<!-- tzlint-disable -->\n```\n\nfoo\n";
        let foo = span_of(source, "foo");
        let out = run(source, &FilterConfig::default(), vec![diag("any", foo)]);
        assert_eq!(rule_ids(&out), vec!["any"]);

        let source = "`<!-- tzlint-disable -->` foo\n";
        let foo = span_of(source, "foo");
        let out = run(source, &FilterConfig::default(), vec![diag("any", foo)]);
        assert_eq!(rule_ids(&out), vec!["any"]);
    }

    #[test]
    fn comments_false_disables_comment_suppression() {
        let source = "<!-- tzlint-disable -->\nfoo\n";
        let foo = span_of(source, "foo");
        let filters = FilterConfig {
            comments: false,
            ..FilterConfig::default()
        };
        let out = run(source, &filters, vec![diag("any", foo)]);
        assert_eq!(rule_ids(&out), vec!["any"]);
    }

    #[test]
    fn node_types_suppresses_diagnostics_inside_matching_nodes() {
        let source = "> quoted\n\noutside\n";
        let quoted = span_of(source, "quoted");
        let outside = span_of(source, "outside");
        let filters = FilterConfig {
            node_types: vec![NodeKind::BLOCKQUOTE],
            ..FilterConfig::default()
        };
        let out = run(
            source,
            &filters,
            vec![diag("r", quoted), diag("r", outside)],
        );
        assert_eq!(rule_ids(&out), vec!["r"]);
        assert_eq!(out[0].span, outside);
    }

    #[test]
    fn node_types_handles_link_code_and_inline_code() {
        let source =
            "[link text](https://example.com)\n\n```\ncode block\n```\n\n`inline code`\n\nplain\n";
        let link = span_of(source, "link text");
        let code = span_of(source, "code block");
        let inline = span_of(source, "inline code");
        let plain = span_of(source, "plain");
        let filters = FilterConfig {
            node_types: vec![NodeKind::LINK, NodeKind::CODE, NodeKind::INLINE_CODE],
            ..FilterConfig::default()
        };
        let out = run(
            source,
            &filters,
            vec![
                diag("r", link),
                diag("r", code),
                diag("r", inline),
                diag("r", plain),
            ],
        );
        assert_eq!(rule_ids(&out), vec!["r"]);
        assert_eq!(out[0].span, plain);
    }

    #[test]
    fn zero_width_diagnostic_is_suppressed_at_node_boundary() {
        let source = "> quoted\n";
        let start = source.find('>').expect("marker") as u32;
        let filters = FilterConfig {
            node_types: vec![NodeKind::BLOCKQUOTE],
            ..FilterConfig::default()
        };
        let out = run(source, &filters, vec![diag("r", Span::new(start, start))]);
        assert!(out.is_empty());
    }

    #[test]
    fn allowlist_literal_and_regex_suppress_overlapping_diagnostics() {
        let source = "Foo 固有表現 bar\n";
        let foo = span_of(source, "Foo");
        let term = span_of(source, "固有表現");
        let bar = span_of(source, "bar");
        let filters = FilterConfig {
            allowlist: vec!["固有表現".to_string(), "/foo/i".to_string()],
            ..FilterConfig::default()
        };
        let out = run(
            source,
            &filters,
            vec![diag("r", foo), diag("r", term), diag("r", bar)],
        );
        assert_eq!(rule_ids(&out), vec!["r"]);
        assert_eq!(out[0].span, bar);
    }

    #[test]
    fn allowlist_url_regex_with_escaped_slashes_and_flags() {
        let source = "visit https://example.com/a now\n";
        let url = span_of(source, "https://example.com/a");
        let filters = FilterConfig {
            allowlist: vec![r"/https?:\/\/\S+/".to_string(), "/VISIT/i".to_string()],
            ..FilterConfig::default()
        };
        let out = run(source, &filters, vec![diag("r", url)]);
        assert!(out.is_empty());
    }

    #[test]
    fn allowlist_regex_uses_fancy_fallback_and_skips_uncompilable() {
        let source = "foobar baz\n";
        let foobar = span_of(source, "foobar");
        let baz = span_of(source, "baz");
        let filters = FilterConfig {
            allowlist: vec![
                "/foo(?=bar)/".to_string(),
                "/[unclosed/".to_string(),
                String::new(),
            ],
            ..FilterConfig::default()
        };
        let out = run(source, &filters, vec![diag("r", foobar), diag("r", baz)]);
        assert_eq!(rule_ids(&out), vec!["r"]);
        assert_eq!(out[0].span, baz);
    }

    #[test]
    fn allowlist_zero_width_regexes_never_suppress_diagnostics() {
        let source = "xfoox\n";
        let whole = span_of(source, "xfoox");
        for pattern in ["/z*/", "/(?=foo)/"] {
            let filters = FilterConfig {
                allowlist: vec![pattern.to_string()],
                ..FilterConfig::default()
            };
            let out = run(source, &filters, vec![diag("r", whole)]);
            assert_eq!(rule_ids(&out), vec!["r"], "pattern {pattern}");
        }
    }

    #[test]
    fn invalid_allowlist_patterns_reports_only_uncompilable_regex_literals() {
        let allowlist = vec![
            "literal".to_string(),
            "/foo/i".to_string(),
            "/[unclosed/".to_string(),
            "/(/".to_string(),
            "/usr/bin".to_string(),
        ];
        assert_eq!(
            invalid_allowlist_patterns(&allowlist),
            vec!["/[unclosed/", "/(/"]
        );
    }

    #[test]
    fn compiled_filter_config_reuses_allowlist_matchers_across_documents() {
        let filters = FilterConfig {
            allowlist: vec![
                "SKIP".to_string(),
                "/foo(?=bar)/".to_string(),
                "/baz/i".to_string(),
            ],
            ..FilterConfig::default()
        };
        let compiled = CompiledFilterConfig::new(&filters);
        for (source, needle) in [("SKIP it\n", "SKIP"), ("foobar\n", "foo"), ("BAZ\n", "BAZ")] {
            let ast = crate::parse(source).expect("parse");
            let bytes = tzlint_ast::to_archive(&ast).expect("archive");
            let archived = tzlint_ast::access(&bytes).expect("access");
            let mut diagnostics = vec![diag("r", span_of(source, needle))];
            apply_compiled_filters_with_resolver(
                archived,
                &compiled,
                identity_rule_id,
                &mut diagnostics,
            );
            assert!(diagnostics.is_empty(), "source: {source:?}");
        }
    }

    #[test]
    fn allowlist_overlap_suppresses_partially_overlapping_diagnostic() {
        let source = "hello\n";
        let filters = FilterConfig {
            allowlist: vec!["ell".to_string()],
            ..FilterConfig::default()
        };
        let out = run(source, &filters, vec![diag("r", Span::new(0, 4))]);
        assert!(out.is_empty());
    }

    #[test]
    fn allowlist_zero_width_diagnostic_matches_at_token_span() {
        let source = "hello\n";
        let filters = FilterConfig {
            allowlist: vec!["hello".to_string()],
            ..FilterConfig::default()
        };
        let out = run(
            source,
            &filters,
            vec![diag("r", Span::new(6, 6)), diag("r", Span::new(0, 0))],
        );
        assert_eq!(rule_ids(&out), vec!["r"]);
        assert_eq!(out[0].span, Span::new(6, 6));
    }

    #[test]
    fn builtin_enable_does_not_clear_namespaced_plugin_disable() {
        let source = "<!-- tzlint-disable acme/heading-increment -->\n<!-- tzlint-enable heading-increment -->\nfoo\n";
        let foo = span_of(source, "foo");
        let out = run(
            source,
            &FilterConfig::default(),
            vec![
                diag("acme/heading-increment", foo),
                diag("heading-increment", foo),
            ],
        );
        assert_eq!(rule_ids(&out), vec!["heading-increment"]);
    }

    #[test]
    fn comment_directives_canonicalize_aliases_via_resolver() {
        fn resolve_alias(id: &str) -> &str {
            match id {
                "MD001" => "heading-increment",
                other => other,
            }
        }
        let source = "<!-- tzlint-disable-next-line MD001 -->\nfoo\n<!-- tzlint-disable ja-technical-writing/MD001 -->\nbar\n<!-- tzlint-enable MD001 -->\nbaz\n";
        let ast = crate::parse(source).expect("parse");
        let bytes = tzlint_ast::to_archive(&ast).expect("archive");
        let archived = tzlint_ast::access(&bytes).expect("access");
        let mut diagnostics = vec![
            diag("heading-increment", span_of(source, "foo")),
            diag("heading-increment", span_of(source, "bar")),
            diag("heading-increment", span_of(source, "baz")),
        ];
        apply_filters_with_resolver(
            archived,
            &FilterConfig::default(),
            resolve_alias,
            &mut diagnostics,
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].span, span_of(source, "baz"));
    }
}
