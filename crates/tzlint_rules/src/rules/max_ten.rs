//! `max-ten` — flag sentences with too many 読点 (Japanese commas).

use serde_json::Value;
use tzlint_ast::morphology::{ArchivedMorphologyV1, ArchivedToken, FeatureKey, Lang};
use tzlint_ast::{ArchivedAst, NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::util::is_sentence_terminator_with;

/// The rule id.
pub const ID: &str = "max-ten";
/// Default maximum number of 読点 per sentence.
const DEFAULT_MAX: usize = 3;
const DEFAULT_TOUTEN: char = '、';
const DEFAULT_KUTEN: char = '。';

/// Flags any sentence whose count of `touten` (読点) exceeds `max`.
///
/// In non-strict mode the rule can optionally use JA morphology to apply the upstream
/// `<名詞>、<名詞>` exception: when a dictionary is available, a comma sitting between two nouns
/// (ignoring bracket tokens and never crossing a sentence boundary) does not count. Without a
/// dictionary the rule still runs with pure surface counting.
pub struct MaxTen {
    meta: RuleMeta,
    max: usize,
    strict: bool,
    touten: char,
    kuten: char,
}

impl MaxTen {
    /// Construct with default options (`max` 3, non-strict, `touten` 「、」, `kuten` 「。」).
    pub fn new() -> Self {
        MaxTen {
            meta: Self::meta_for(false),
            max: DEFAULT_MAX,
            strict: false,
            touten: DEFAULT_TOUTEN,
            kuten: DEFAULT_KUTEN,
        }
    }

    /// The rule metadata for the selected `strict` mode: strict mode is pure surface (no optional
    /// morphology); non-strict mode optionally uses JA morphology when available.
    fn meta_for(strict: bool) -> RuleMeta {
        let meta = RuleMeta::new(
            ID,
            Severity::Warning,
            vec![NodeKind::PARAGRAPH, NodeKind::HEADING, NodeKind::TABLE_CELL],
        );
        if strict {
            meta.for_language(Lang::JA)
        } else {
            meta.with_optional_morphology(Lang::JA)
        }
    }

    /// Construct from config `options`, leniently. Reads `max` (integer), `strict` (boolean),
    /// `touten` and `kuten` (first character of a string); missing/wrong-typed values keep the
    /// defaults.
    pub fn from_options(options: &Value) -> Self {
        let mut rule = Self::new();
        if let Some(max) = options.get("max").and_then(Value::as_u64) {
            // Fail safe toward "no limit" on a 32-bit target rather than truncating.
            rule.max = usize::try_from(max).unwrap_or(usize::MAX);
        }
        if let Some(strict) = options.get("strict").and_then(Value::as_bool) {
            rule.strict = strict;
            rule.meta = Self::meta_for(strict);
        }
        if let Some(c) = options
            .get("touten")
            .and_then(Value::as_str)
            .and_then(|s| s.chars().next())
        {
            rule.touten = c;
        }
        if let Some(c) = options
            .get("kuten")
            .and_then(Value::as_str)
            .and_then(|s| s.chars().next())
        {
            rule.kuten = c;
        }
        rule
    }

    fn message(&self, count: usize) -> String {
        format!(
            "一文に「{}」が {count} 個あります。上限は {} 個です。",
            self.touten, self.max
        )
    }
}

impl Default for MaxTen {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `node` sits inside a `BlockQuote` subtree, matching upstream's
/// `helper.isChildNode(node, [Syntax.BlockQuote])`. The parent walk is cycle-safe: it is bounded
/// by the AST node count so a malformed archive cannot loop.
fn is_inside_blockquote(node: NodeRef<'_>) -> bool {
    let max_steps = node.ast().len();
    let mut current = node.parent();
    let mut steps = 0usize;
    while let Some(ancestor) = current {
        if steps >= max_steps {
            break;
        }
        if ancestor.kind() == NodeKind::BLOCKQUOTE {
            return true;
        }
        current = ancestor.parent();
        steps += 1;
    }
    false
}

/// Resolve a morphology feature value (e.g. POS) of `token`, or `None`.
fn feature<'a>(
    token: &ArchivedToken,
    table: &'a ArchivedMorphologyV1,
    key: FeatureKey,
) -> Option<&'a str> {
    token
        .features(table)
        .find(|(k, _)| *k == key)
        .and_then(|(_, value)| value)
}

/// Whether `token` is a bracket token for the `<名詞>、<名詞>` exception: an IPADIC 記号/括弧*
/// token, or a surface `"("` / `")"`.
fn is_bracket(token: &ArchivedToken, table: &ArchivedMorphologyV1, ast: &ArchivedAst) -> bool {
    let ipadic_bracket = feature(token, table, FeatureKey::POS) == Some("記号")
        && feature(token, table, FeatureKey::POS_SUB_1).is_some_and(|sub| sub.starts_with("括弧"));
    ipadic_bracket || matches!(ast.text_of(token.surface()), Some("(" | ")"))
}

/// Whether `token`'s surface contains any sentence terminator for the configured `kuten`.
fn surface_has_terminator(token: &ArchivedToken, ast: &ArchivedAst, kuten: char) -> bool {
    ast.text_of(token.surface())
        .is_some_and(|text| text.chars().any(|c| is_sentence_terminator_with(c, kuten)))
}

/// A prose item extracted from a block's subtree: either a non-code [`NodeKind::TEXT`] run or an
/// explicit Markdown hard line break ([`NodeKind::BREAK`], e.g. trailing `\` or two spaces).
enum ProseSegment<'ast> {
    Text(u32, &'ast str),
    Break(u32),
}

/// Collect prose runs and explicit Markdown hard breaks (`NodeKind::BREAK`) from `block`'s
/// subtree in document order, skipping non-prose subtrees (`CODE`, `INLINE_CODE`, `HTML`, `MATH`,
/// `INLINE_MATH`) and link URLs. Cycle-safe and bounded by `ast.len()`.
fn collect_prose_segments<'ast>(block: NodeRef<'ast>, out: &mut Vec<ProseSegment<'ast>>) {
    let ast = block.ast();
    let max_steps = ast.len();
    let mut seen_inline = [0u32; 32];
    let mut seen_len = 0usize;
    let mut spill: Option<Vec<bool>> = None;
    let mut stack = vec![block];
    let mut queued = 1usize;
    while let Some(cur) = stack.pop() {
        match cur.kind() {
            NodeKind::TEXT => {
                out.push(ProseSegment::Text(cur.span().start, cur.text()));
                continue;
            }
            NodeKind::BREAK => {
                out.push(ProseSegment::Break(cur.span().start));
                continue;
            }
            NodeKind::CODE
            | NodeKind::INLINE_CODE
            | NodeKind::HTML
            | NodeKind::MATH
            | NodeKind::INLINE_MATH => continue,
            _ => {}
        }

        let id = cur.id().0;
        if spill.is_some() {
            if let Some(slot) = spill.as_mut().and_then(|bits| bits.get_mut(id as usize)) {
                if *slot {
                    continue;
                }
                *slot = true;
            }
        } else if seen_inline.iter().take(seen_len).any(|&seen| seen == id) {
            continue;
        } else if let Some(slot) = seen_inline.get_mut(seen_len) {
            *slot = id;
            seen_len += 1;
        } else {
            let mut bits = vec![false; max_steps];
            for &seen in seen_inline.iter().take(seen_len) {
                if let Some(slot) = bits.get_mut(seen as usize) {
                    *slot = true;
                }
            }
            if let Some(slot) = bits.get_mut(id as usize) {
                *slot = true;
            }
            spill = Some(bits);
        }

        let start = stack.len();
        for child in cur.children() {
            if queued >= max_steps {
                break;
            }
            queued += 1;
            stack.push(child);
        }
        if let Some(tail) = stack.get_mut(start..) {
            tail.reverse();
        }
    }
}

/// Whether the prose `touten` at `abs_start..abs_end` (within the sentence spanning
/// `sent_start..next_break`) is the upstream `<名詞>、<名詞>` exception.
///
/// The surrounding tokens are searched outward from the matching `touten` token, skipping
/// brackets and stopping at a sentence boundary (a token before `sent_start`, a token at or
/// after `next_break`, or a token whose surface contains a sentence terminator).
#[allow(clippy::too_many_arguments)]
fn is_excepted_noun_touten(
    abs_start: u32,
    abs_end: u32,
    sent_start: u32,
    next_break: Option<u32>,
    tokens: &[&ArchivedToken],
    table: &ArchivedMorphologyV1,
    ast: &ArchivedAst,
    kuten: char,
) -> bool {
    let Ok(idx) = tokens.binary_search_by_key(&(abs_start, abs_end), |token| {
        (token.surface().start, token.surface().end)
    }) else {
        return false;
    };

    let mut before: Option<&ArchivedToken> = None;
    let mut cursor = idx;
    while cursor > 0 {
        cursor -= 1;
        let Some(&token) = tokens.get(cursor) else {
            break;
        };
        if token.surface().start < sent_start || surface_has_terminator(token, ast, kuten) {
            break;
        }
        if is_bracket(token, table, ast) {
            continue;
        }
        before = Some(token);
        break;
    }
    let Some(before) = before else {
        return false;
    };
    if feature(before, table, FeatureKey::POS) != Some("名詞") {
        return false;
    }

    let mut after: Option<&ArchivedToken> = None;
    let mut cursor = idx.saturating_add(1);
    while let Some(&token) = tokens.get(cursor) {
        if token.surface().start < sent_start
            || next_break.is_some_and(|brk| token.surface().start >= brk)
            || surface_has_terminator(token, ast, kuten)
        {
            break;
        }
        if is_bracket(token, table, ast) {
            cursor = cursor.saturating_add(1);
            continue;
        }
        after = Some(token);
        break;
    }
    after.is_some_and(|token| feature(token, table, FeatureKey::POS) == Some("名詞"))
}

impl Rule for MaxTen {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        if is_inside_blockquote(node) {
            return;
        }

        // Collect prose runs and explicit Markdown hard breaks so inline code / HTML / math /
        // link URLs are excluded while hard breaks (`\` or two trailing spaces) still split
        // sentences.
        let mut segments: Vec<ProseSegment<'ast>> = Vec::new();
        collect_prose_segments(node, &mut segments);
        if segments.is_empty() && node.first_child().is_none() {
            segments.push(ProseSegment::Text(node.span().start, node.text()));
        }

        let ast = cx.ast();
        let table = if self.strict { None } else { cx.morphology() };

        // Morphology tokens for this node, filtered to the prose runs in O(T log R) so tokens
        // inside excluded subtrees cannot influence the `<名詞>、<名詞>` exception. Also record
        // every prose sentence-boundary byte offset (both `BREAK` nodes and prose sentence
        // terminators including `\n`) so forward noun lookahead stops at the exact same
        // sentence boundaries as the counting loop even when the tokenizer emits no `\n` token.
        let mut tokens: Vec<&'ast ArchivedToken> = Vec::new();
        let mut boundary_offsets: Vec<u32> = Vec::new();
        if table.is_some() {
            let mut run_bounds: Vec<(u32, u32)> = Vec::new();
            for segment in &segments {
                match *segment {
                    ProseSegment::Text(base, text) => {
                        run_bounds.push((
                            base,
                            base.saturating_add(u32::try_from(text.len()).unwrap_or(u32::MAX)),
                        ));
                        for (i, c) in text.char_indices() {
                            if is_sentence_terminator_with(c, self.kuten) {
                                boundary_offsets.push(base.saturating_add(i as u32));
                            }
                        }
                    }
                    ProseSegment::Break(offset) => boundary_offsets.push(offset),
                }
            }
            if !run_bounds.is_sorted_by_key(|&(start, end)| (start, end)) {
                run_bounds.sort_unstable_by_key(|&(start, end)| (start, end));
            }
            if !boundary_offsets.is_sorted() {
                boundary_offsets.sort_unstable();
            }
            tokens.extend(cx.tokens_of(node.id()));
            if !tokens.is_sorted_by_key(|token| (token.surface().start, token.surface().end)) {
                tokens.sort_by_key(|token| (token.surface().start, token.surface().end));
            }
            tokens.retain(|token| {
                let surface = token.surface();
                let pos = run_bounds.partition_point(|&(start, _)| start <= surface.start);
                pos.checked_sub(1)
                    .and_then(|idx| run_bounds.get(idx))
                    .is_some_and(|&(start, end)| surface.start >= start && surface.end <= end)
            });
        }

        let mut sent_start: Option<u32> = None;
        let mut sent_end: u32 = 0;
        let mut ten_count: usize = 0;

        for segment in segments {
            match segment {
                ProseSegment::Break(_) => {
                    if ten_count > self.max
                        && let Some(start) = sent_start
                    {
                        cx.report(Span::new(start, sent_end), self.message(ten_count));
                    }
                    sent_start = None;
                    sent_end = 0;
                    ten_count = 0;
                }
                ProseSegment::Text(base, text) => {
                    for (i, c) in text.char_indices() {
                        let abs_start = base.saturating_add(i as u32);
                        let abs_end = abs_start.saturating_add(c.len_utf8() as u32);
                        if sent_start.is_none() {
                            sent_start = Some(abs_start);
                        }
                        sent_end = abs_end;

                        if c == self.touten {
                            let excepted = !self.strict
                                && !is_sentence_terminator_with(c, self.kuten)
                                && sent_start.is_some_and(|start| {
                                    table.is_some_and(|table| {
                                        let next_boundary = boundary_offsets
                                            .get(boundary_offsets.partition_point(|&b| b < abs_end))
                                            .copied();
                                        is_excepted_noun_touten(
                                            abs_start,
                                            abs_end,
                                            start,
                                            next_boundary,
                                            &tokens,
                                            table,
                                            ast,
                                            self.kuten,
                                        )
                                    })
                                });
                            if !excepted {
                                ten_count += 1;
                            }
                        }

                        if is_sentence_terminator_with(c, self.kuten) {
                            if ten_count > self.max
                                && let Some(start) = sent_start
                            {
                                cx.report(Span::new(start, sent_end), self.message(ten_count));
                            }
                            sent_start = None;
                            sent_end = 0;
                            ten_count = 0;
                        }
                    }
                }
            }
        }
        if ten_count > self.max
            && let Some(start) = sent_start
        {
            cx.report(Span::new(start, sent_end), self.message(ten_count));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{diagnose, diagnose_with_morphology};
    use serde_json::json;
    use tzlint_ast::morphology::{MorphologyBuilder, Tagset, TokenAttrs};
    use tzlint_ast::{NodeId, Span};

    fn push_char_tokens(
        b: &mut MorphologyBuilder,
        node: NodeId,
        source: &str,
        classify: impl Fn(char) -> Vec<(FeatureKey, &'static str)>,
    ) {
        let body = source.trim_end_matches('\n');
        for (i, c) in body.char_indices() {
            let feats = classify(c);
            let refs: Vec<(FeatureKey, &str)> =
                feats.iter().map(|(key, value)| (*key, *value)).collect();
            b.push_token(
                TokenAttrs {
                    node,
                    surface: Span::new(i as u32, (i + c.len_utf8()) as u32),
                    lang: Lang::JA,
                    tagset: Tagset::IPADIC,
                    flags: 0,
                },
                None,
                None,
                &refs,
            );
        }
    }

    fn classify_noun_or_symbol(c: char) -> Vec<(FeatureKey, &'static str)> {
        match c {
            '、' => vec![(FeatureKey::POS, "記号"), (FeatureKey::POS_SUB_1, "読点")],
            '。' => vec![(FeatureKey::POS, "記号"), (FeatureKey::POS_SUB_1, "句点")],
            '(' | '（' => vec![
                (FeatureKey::POS, "記号"),
                (FeatureKey::POS_SUB_1, "括弧開き"),
            ],
            ')' | '）' => vec![
                (FeatureKey::POS, "記号"),
                (FeatureKey::POS_SUB_1, "括弧閉じ"),
            ],
            _ => vec![(FeatureKey::POS, "名詞")],
        }
    }

    #[test]
    fn flags_too_many_commas() {
        let rule = MaxTen::new(); // max 3
        let diags = diagnose(&rule, "あ、い、う、え、お。\n");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("上限は 3 個"));
    }

    #[test]
    fn within_limit_passes() {
        assert!(diagnose(&MaxTen::new(), "あ、い、う。\n").is_empty());
        // Exactly max passes (strict >).
        assert!(diagnose(&MaxTen::new(), "あ、い、う、え。\n").is_empty());
    }

    #[test]
    fn sentence_splits_on_exclamation_question_and_newline() {
        assert!(diagnose(&MaxTen::new(), "あ、い、う！え、お、か。\n").is_empty());
        assert!(diagnose(&MaxTen::new(), "あ、い、う？え、お、か。\n").is_empty());
        assert!(diagnose(&MaxTen::new(), "あ、い、う\nえ、お、か。\n").is_empty());
    }

    #[test]
    fn markdown_hard_line_breaks_split_sentences_while_inline_code_newlines_do_not() {
        // Backslash hard break (`\` + `\n`) produces a `NodeKind::BREAK`.
        assert!(diagnose(&MaxTen::new(), "あ、い、う\\\nえ、お、か。\n").is_empty());
        // Two trailing spaces + `\n` also produces a `NodeKind::BREAK`.
        assert!(diagnose(&MaxTen::new(), "あ、い、う  \nえ、お、か。\n").is_empty());
        // Both sentences are still checked individually across a hard break.
        let diags = diagnose(&MaxTen::new(), "あ、い、う、え、お\\\nか、き、く。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
        // A newline inside inline code is NOT a sentence boundary.
        let diags = diagnose(&MaxTen::new(), "あ、い、う、`x\ny`え、お、か。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
    }

    #[test]
    fn hard_break_prevents_noun_sandwich_across_break() {
        // A hard break separates the trailing comma of line 1 from the noun on line 2, so the
        // `<名詞>、<名詞>` exception must not cross the `BREAK` node.
        let src = "名詞、\\\n名詞。\n";
        let rule = MaxTen::from_options(&json!({"max": 0}));
        let diags = diagnose_with_morphology(&rule, src, |p, b| {
            push_char_tokens(b, p, src, classify_noun_or_symbol);
        });
        assert_eq!(diags.len(), 1, "{diags:?}");
    }

    #[test]
    fn soft_newline_and_terminator_touten_stop_noun_lookahead_even_without_newline_token() {
        // Simulate a tokenizer (like IPADIC) that omits `\n` tokens: a trailing `、` before `\n`
        // must not look across `\n` into the next sentence's noun.
        let src = "名詞、\n名詞。\n";
        let rule = MaxTen::from_options(&json!({"max": 0}));
        let diags = diagnose_with_morphology(&rule, src, |p, b| {
            let body = src.trim_end_matches('\n');
            for (i, c) in body.char_indices() {
                if c == '\n' {
                    continue;
                }
                let feats = classify_noun_or_symbol(c);
                let refs: Vec<(FeatureKey, &str)> =
                    feats.iter().map(|(key, value)| (*key, *value)).collect();
                b.push_token(
                    TokenAttrs {
                        node: p,
                        surface: Span::new(i as u32, (i + c.len_utf8()) as u32),
                        lang: Lang::JA,
                        tagset: Tagset::IPADIC,
                        flags: 0,
                    },
                    None,
                    None,
                    &refs,
                );
            }
        });
        assert_eq!(diags.len(), 1, "{diags:?}");

        // When `touten` is itself a sentence terminator (`touten == kuten == '。'`), it terminates
        // its own sentence and must not be excepted using the next sentence's noun.
        let same_delim = "猫。犬。\n";
        let rule = MaxTen::from_options(&json!({"max": 0, "touten": "。", "kuten": "。"}));
        let diags = diagnose_with_morphology(&rule, same_delim, |p, b| {
            push_char_tokens(b, p, same_delim, classify_noun_or_symbol);
        });
        assert_eq!(diags.len(), 2, "{diags:?}");
    }

    #[test]
    fn trailing_sentence_without_kuten_is_checked() {
        let diags = diagnose(&MaxTen::new(), "あ、い、う、え、お\n");
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn from_options_overrides() {
        let rule = MaxTen::from_options(&json!({"max": 1}));
        // max 1: a sentence with 2 読点 exceeds it (1 alone would pass — strict >).
        assert_eq!(diagnose(&rule, "あ、い、う。\n").len(), 1);
        assert!(diagnose(&rule, "あ、い。\n").is_empty());
        assert_eq!(MaxTen::from_options(&json!({"touten": ","})).touten, ',');
        assert_eq!(MaxTen::from_options(&json!({"kuten": "."})).kuten, '.');
    }

    #[test]
    fn skips_blockquote_paragraphs_including_nested_quotes() {
        assert!(diagnose(&MaxTen::new(), "> あ、い、う、え、お。\n").is_empty());
        assert!(diagnose(&MaxTen::new(), "> > あ、い、う、え、お。\n").is_empty());
        // A paragraph outside a blockquote is still checked.
        let diags = diagnose(&MaxTen::new(), "> 引用。\n\nあ、い、う、え、お。\n");
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn inline_code_commas_and_terminators_are_excluded() {
        // Commas inside inline code do not count at all.
        assert!(diagnose(&MaxTen::new(), "これは、`a、b、c、d、e`です。\n").is_empty());

        // A sentence terminator inside inline code does not split the surrounding sentence.
        let diags = diagnose(&MaxTen::new(), "あ、い、う、`。`え、お、か。\n");
        assert_eq!(diags.len(), 1);

        // Prose commas around inline code still count as one sentence.
        let diags = diagnose(
            &MaxTen::new(),
            "間に、Str以外の`code`Nodeが、あっても、OKと、聞いています。\n",
        );
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn link_urls_are_excluded() {
        let diags = diagnose(
            &MaxTen::new(),
            "[ラベル](https://example.com/a、b、c、d、e)です。\n",
        );
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn noun_comma_noun_is_excepted_with_morphology_when_not_strict() {
        let src = "名詞、名詞、名詞、名詞、名詞の場合は例外\n";
        let diags = diagnose_with_morphology(&MaxTen::new(), src, |p, b| {
            push_char_tokens(b, p, src, classify_noun_or_symbol);
        });
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn strict_mode_ignores_morphology_exception_and_has_no_optional_morphology() {
        let strict = MaxTen::from_options(&json!({"strict": true}));
        assert!(!strict.meta().uses_morphology());
        assert_eq!(strict.meta().optional_morphology_lang(), None);

        let src = "名詞、名詞、名詞、名詞、名詞の場合は例外\n";
        let diags = diagnose_with_morphology(&strict, src, |p, b| {
            push_char_tokens(b, p, src, classify_noun_or_symbol);
        });
        assert_eq!(diags.len(), 1, "{diags:?}");
    }

    #[test]
    fn bracket_tokens_are_skipped_in_noun_comma_noun_exception() {
        let ascii_src = "ビスケットの主な材料は(1)小麦粉、(2)牛乳、(3)ショートニング、(4)バター、(5)砂糖である。\n";
        let diags = diagnose_with_morphology(&MaxTen::new(), ascii_src, |p, b| {
            push_char_tokens(b, p, ascii_src, classify_noun_or_symbol);
        });
        assert!(diags.is_empty(), "{diags:?}");

        let fullwidth_src = "（大文字）、（小文字）、（大文字）、（小文字）、（大文字）。\n";
        let diags = diagnose_with_morphology(&MaxTen::new(), fullwidth_src, |p, b| {
            push_char_tokens(b, p, fullwidth_src, classify_noun_or_symbol);
        });
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn non_noun_neighbor_is_still_counted() {
        let src = "名詞、は、名詞、は、名詞、は、名詞、は、名詞。\n";
        let diags = diagnose_with_morphology(&MaxTen::new(), src, |p, b| {
            push_char_tokens(b, p, src, |c| {
                if c == 'は' {
                    vec![(FeatureKey::POS, "助詞")]
                } else {
                    classify_noun_or_symbol(c)
                }
            });
        });
        assert_eq!(diags.len(), 1, "{diags:?}");
    }

    #[test]
    fn sentence_boundary_prevents_looking_across_kuten_for_noun_neighbors() {
        // Manually tokenize the first sentence as a single 名詞 token whose surface includes the
        // terminator, then a leading comma in the next sentence. The comma must NOT be excepted
        // by looking backwards across the sentence boundary.
        let src = "名詞。、名詞。\n";
        let rule = MaxTen::from_options(&json!({"max": 0}));
        let diags = diagnose_with_morphology(&rule, src, |p, b| {
            let push =
                |b: &mut MorphologyBuilder, start: u32, end: u32, feats: &[(FeatureKey, &str)]| {
                    b.push_token(
                        TokenAttrs {
                            node: p,
                            surface: Span::new(start, end),
                            lang: Lang::JA,
                            tagset: Tagset::IPADIC,
                            flags: 0,
                        },
                        None,
                        None,
                        feats,
                    );
                };
            push(b, 0, 9, &[(FeatureKey::POS, "名詞")]); // 名詞。
            push(
                b,
                9,
                12,
                &[(FeatureKey::POS, "記号"), (FeatureKey::POS_SUB_1, "読点")],
            ); // 、
            push(b, 12, 18, &[(FeatureKey::POS, "名詞")]); // 名詞
            push(
                b,
                18,
                21,
                &[(FeatureKey::POS, "記号"), (FeatureKey::POS_SUB_1, "句点")],
            ); // 。
        });
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!((diags[0].span.start, diags[0].span.end), (9, 21));
    }

    #[test]
    fn without_morphology_it_falls_back_to_surface_counting() {
        // cx.morphology() is None in `diagnose`, yet the rule still runs and flags > max prose
        // commas (graceful degradation, not skipped).
        let diags = diagnose(&MaxTen::new(), "名詞、名詞、名詞、名詞、名詞。\n");
        assert_eq!(diags.len(), 1, "{diags:?}");
    }
}
