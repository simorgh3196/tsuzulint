//! `ja-no-space-between-full-width` — disallow a half-width ASCII space between two full-width
//! Japanese characters.
//!
//! Ported from `textlint-rule-ja-no-space-between-full-width` (off-preset / opt-in), with autofix
//! removing the space.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

use crate::util::is_japanese_char;

/// The rule id.
pub const ID: &str = "ja-no-space-between-full-width";

const MESSAGE: &str = "原則として、全角文字どうしの間にスペースを入れません。";

/// Flags half-width ASCII spaces sitting between two full-width Japanese characters.
pub struct JaNoSpaceBetweenFullWidth {
    meta: RuleMeta,
}

impl JaNoSpaceBetweenFullWidth {
    /// Construct the rule (no options).
    pub fn new() -> Self {
        Self {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT])
                .for_language(Lang::JA)
                .default_off(),
        }
    }
}

impl Default for JaNoSpaceBetweenFullWidth {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for JaNoSpaceBetweenFullWidth {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let base = node.span().start;
        let text = node.text();
        let mut iter = text.char_indices().peekable();
        let mut prev: Option<(usize, char)> = None;

        while let Some((i, c)) = iter.next() {
            if c != ' ' {
                prev = Some((i, c));
                continue;
            }

            let start = i;
            let mut end = i + 1;
            let mut last = (i, c);
            while let Some(&(_, next_c)) = iter.peek() {
                if next_c != ' ' {
                    break;
                }
                if let Some((k, consumed)) = iter.next() {
                    last = (k, consumed);
                    end = k + consumed.len_utf8();
                }
            }

            let next = iter.peek().copied();
            if let (Some((_, prev_c)), Some((_, next_c))) = (prev, next)
                && is_japanese_char(prev_c)
                && is_japanese_char(next_c)
            {
                let span = Span::new(
                    base.saturating_add(start as u32),
                    base.saturating_add(end as u32),
                );
                cx.report_with_fixes(span, MESSAGE, [Fix::delete(span)]);
            }
            prev = Some(last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    fn fixed(source: &str) -> String {
        let rule = JaNoSpaceBetweenFullWidth::new();
        let diags = diagnose(&rule, source);
        tzlint_core::apply_fixes(source, &diags).output
    }

    #[test]
    fn flags_a_space_between_two_japanese_characters() {
        let rule = JaNoSpaceBetweenFullWidth::new();
        let src = "これは ダメです\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(
            &src[diags[0].span.start as usize..diags[0].span.end as usize],
            " "
        );
        assert_eq!(diags[0].fixes[0].replacement, "");
        assert_eq!(fixed(src), "これはダメです\n");
    }

    #[test]
    fn tight_japanese_and_full_width_space_are_clean() {
        let rule = JaNoSpaceBetweenFullWidth::new();
        assert!(diagnose(&rule, "これは正解\n").is_empty());
        assert!(diagnose(&rule, "これは　正解\n").is_empty());
        assert!(diagnose(&rule, "This is a pen.\n").is_empty());
        assert!(diagnose(&rule, "This is 大丈夫\n").is_empty());
    }

    #[test]
    fn removes_multiple_ascii_spaces_as_one_span() {
        let rule = JaNoSpaceBetweenFullWidth::new();
        let src = "これは  ダメ\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(
            &src[diags[0].span.start as usize..diags[0].span.end as usize],
            "  "
        );
        assert_eq!(fixed(src), "これはダメ\n");
    }

    #[test]
    fn katakana_and_kanji_are_both_checked() {
        assert_eq!(
            fixed("ユーザー インターフェース\n"),
            "ユーザーインターフェース\n"
        );
        assert_eq!(fixed("日本語 テスト\n"), "日本語テスト\n");
    }

    #[test]
    fn code_blocks_inline_code_and_urls_are_ignored() {
        let rule = JaNoSpaceBetweenFullWidth::new();
        let src = "```\nこれは ダメ\n```\n\n`これは ダメ`\n\n[東京](https://example.com/a b)\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn indentation_and_line_breaks_are_not_flagged() {
        let rule = JaNoSpaceBetweenFullWidth::new();
        let src = "- これは\n  つづき\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn multibyte_offsets_are_absolute() {
        let rule = JaNoSpaceBetweenFullWidth::new();
        let src = "日本語 漢字\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        // "日本語" is 9 bytes; the space is byte 9..10.
        assert_eq!((diags[0].span.start, diags[0].span.end), (9, 10));
    }
}
