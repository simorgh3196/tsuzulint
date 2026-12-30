//! `ja-no-space-around-parentheses` — disallow ASCII/full-width spaces immediately outside or
//! inside full-width parentheses `（` `）`.
//!
//! Ported from `textlint-rule-ja-no-space-around-parentheses` (off-preset / opt-in), with autofix
//! removing the redundant space. Continuation-line indentation before `（` is preserved.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "ja-no-space-around-parentheses";

const MESSAGE: &str = "かっこの外側、内側ともにスペースを入れません。";

/// Flags spaces adjacent to the full-width parentheses `（` and `）`.
pub struct JaNoSpaceAroundParentheses {
    meta: RuleMeta,
}

impl JaNoSpaceAroundParentheses {
    /// Construct the rule (no options).
    pub fn new() -> Self {
        Self {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT])
                .for_language(Lang::JA)
                .default_off(),
        }
    }
}

impl Default for JaNoSpaceAroundParentheses {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `c` is a space character targeted by this rule (ASCII or full-width space).
fn is_spacing(c: char) -> bool {
    matches!(c, ' ' | '　')
}

/// Whether the spaces ending at `run_start` are only line indentation (only spaces/tabs since the
/// start of the line).
fn is_line_indentation(text: &str, run_start: usize) -> bool {
    let line_start = text
        .get(..run_start)
        .and_then(|before| before.rfind('\n'))
        .map_or(0, |newline| newline.saturating_add(1));
    text.get(line_start..run_start)
        .is_some_and(|prefix| prefix.chars().all(|c| matches!(c, ' ' | '\t')))
}

impl Rule for JaNoSpaceAroundParentheses {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let base = node.span().start;
        let text = node.text();
        let mut iter = text.char_indices().peekable();
        let mut prev: Option<(usize, char)> = None;

        while let Some((i, c)) = iter.next() {
            if !is_spacing(c) {
                prev = Some((i, c));
                continue;
            }

            let start = i;
            let mut end = i + c.len_utf8();
            let mut last = (i, c);
            while let Some(&(_, next_c)) = iter.peek() {
                if !is_spacing(next_c) {
                    break;
                }
                if let Some((k, consumed)) = iter.next() {
                    last = (k, consumed);
                    end = k + consumed.len_utf8();
                }
            }

            let next = iter.peek().copied();
            let adjacent = prev.is_some_and(|(_, prev_c)| matches!(prev_c, '（' | '）'))
                || next.is_some_and(|(_, next_c)| matches!(next_c, '（' | '）'));
            if !adjacent {
                prev = Some(last);
                continue;
            }

            // A space run at the start of a line immediately before `（` is list/continuation
            // indentation, not prose spacing between a word and the parenthesis.
            if next.is_some_and(|(_, next_c)| next_c == '（') && is_line_indentation(text, start) {
                prev = Some(last);
                continue;
            }

            let span = Span::new(
                base.saturating_add(start as u32),
                base.saturating_add(end as u32),
            );
            cx.report_with_fixes(span, MESSAGE, [Fix::delete(span)]);
            prev = Some(last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    fn fixed(source: &str) -> String {
        let rule = JaNoSpaceAroundParentheses::new();
        let diags = diagnose(&rule, source);
        tzlint_core::apply_fixes(source, &diags).output
    }

    #[test]
    fn removes_spaces_around_full_width_parentheses() {
        let rule = JaNoSpaceAroundParentheses::new();
        let cases = [
            ("これは （ダメ）です\n", "これは（ダメ）です\n"),
            ("これは（ ダメ）です\n", "これは（ダメ）です\n"),
            ("これは（ダメ ）です\n", "これは（ダメ）です\n"),
            ("これは（ダメ） です\n", "これは（ダメ）です\n"),
        ];
        for (src, want) in cases {
            let diags = diagnose(&rule, src);
            assert_eq!(diags.len(), 1, "{src:?} -> {diags:?}");
            assert_eq!(fixed(src), want);
        }

        let src = "これは　（ダメ）　です\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(fixed(src), "これは（ダメ）です\n");
    }

    #[test]
    fn removes_multiple_spaces_and_inside_empty_parentheses_once() {
        let rule = JaNoSpaceAroundParentheses::new();
        let src = "これは  （ダメ）\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(fixed(src), "これは（ダメ）\n");

        let src = "これは（ ）です\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(fixed(src), "これは（）です\n");
    }

    #[test]
    fn clean_parentheses_and_ascii_parentheses_are_not_flagged() {
        let rule = JaNoSpaceAroundParentheses::new();
        assert!(diagnose(&rule, "これは（ダメ）です\n").is_empty());
        assert!(diagnose(&rule, "これは (dam e) です\n").is_empty());
        assert!(diagnose(&rule, "「ダメ」\n").is_empty());
    }

    #[test]
    fn continuation_line_indentation_before_open_parenthesis_is_preserved() {
        let rule = JaNoSpaceAroundParentheses::new();
        let src = "- 箇条書きの文を\n  （括弧）で続ける。\n";
        assert!(diagnose(&rule, src).is_empty());
        let src = "1. 番号付きの文を\n   （括弧）で続ける。\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn spaces_after_a_continuation_line_parenthesis_are_still_removed() {
        let src = "- 箇条書きの文を\n  （括弧） で続ける。\n";
        assert_eq!(fixed(src), "- 箇条書きの文を\n  （括弧）で続ける。\n");
    }

    #[test]
    fn code_blocks_inline_code_and_urls_are_ignored() {
        let rule = JaNoSpaceAroundParentheses::new();
        let src = "```\nこれは （ダメ）です\n```\n\n`これは （ダメ）です`\n\n[リンク（テキスト）](https://example.com/a b)\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn multibyte_offsets_span_the_removed_space() {
        let rule = JaNoSpaceAroundParentheses::new();
        let src = "日本語 （括弧）\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        // "日本語" is 9 bytes; the space is byte 9..10.
        assert_eq!((diags[0].span.start, diags[0].span.end), (9, 10));
    }
}
