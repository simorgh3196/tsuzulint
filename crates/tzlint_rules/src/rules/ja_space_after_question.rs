//! `ja-space-after-question` — require a full-width space (`　`) after `？` when another sentence
//! or clause follows.
//!
//! Ported from `textlint-rule-ja-space-after-question` (off-preset / opt-in), with autofix. A
//! half-width space immediately after `？` is replaced with a full-width space, and a missing
//! space before a following non-closing/non-sentence-punctuation character is inserted.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "ja-space-after-question";

const MESSAGE: &str =
    "文末に疑問符を使用し、後に別の文が続く場合は、直後に全角スペースを挿入します。";

/// Requires a full-width space after `？` when prose continues.
pub struct JaSpaceAfterQuestion {
    meta: RuleMeta,
}

impl JaSpaceAfterQuestion {
    /// Construct the rule (no options).
    pub fn new() -> Self {
        Self {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT])
                .for_language(Lang::JA)
                .default_off(),
        }
    }
}

impl Default for JaSpaceAfterQuestion {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `c` ends a sentence/clause (or an exclamation/question) and therefore needs no
/// following full-width space after `！`/`？`.
fn is_closing_or_punctuation(c: char) -> bool {
    matches!(
        c,
        '。' | '、'
            | '，'
            | '．'
            | '.'
            | ','
            | '：'
            | ':'
            | '；'
            | ';'
            | '）'
            | ')'
            | '］'
            | ']'
            | '｝'
            | '}'
            | '」'
            | '』'
            | '】'
            | '》'
            | '〉'
            | '〕'
            | '〙'
            | '〛'
            | '”'
            | '’'
            | '！'
            | '？'
            | '!'
            | '?'
    )
}

impl Rule for JaSpaceAfterQuestion {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let base = node.span().start;
        let text = node.text();

        for (i, c) in text.char_indices() {
            if c != '？' {
                continue;
            }
            let mark_end = i + c.len_utf8();
            let Some(rest) = text.get(mark_end..) else {
                continue;
            };
            let Some(next) = rest.chars().next() else {
                continue;
            };

            if next == '　' {
                continue;
            }
            if next == ' ' || next == '\t' {
                let ws_len = rest
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
                let Some(after_ws) = rest.get(ws_len..).and_then(|s| s.chars().next()) else {
                    continue;
                };
                if after_ws.is_whitespace() || is_closing_or_punctuation(after_ws) {
                    continue;
                }
                let span = Span::new(
                    base.saturating_add(mark_end as u32),
                    base.saturating_add((mark_end + ws_len) as u32),
                );
                cx.report_with_fixes(span, MESSAGE, [Fix::replace(span, "　")]);
                continue;
            }
            if next.is_whitespace() || is_closing_or_punctuation(next) {
                continue;
            }
            let pos = base.saturating_add(mark_end as u32);
            let span = Span::new(pos, pos);
            cx.report_with_fixes(span, MESSAGE, [Fix::replace(span, "　")]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    fn fixed(source: &str) -> String {
        let rule = JaSpaceAfterQuestion::new();
        let diags = diagnose(&rule, source);
        tzlint_core::apply_fixes(source, &diags).output
    }

    #[test]
    fn inserts_a_full_width_space_after_question_before_continuation() {
        let rule = JaSpaceAfterQuestion::new();
        let src = "どう操作したらよいのか？という疑問に答えます。\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].fixes[0].replacement, "　");
        assert_eq!(
            fixed(src),
            "どう操作したらよいのか？　という疑問に答えます。\n"
        );
    }

    #[test]
    fn replaces_a_half_width_space_with_a_full_width_space() {
        let rule = JaSpaceAfterQuestion::new();
        let src = "どう操作したらよいのか？ という疑問に答えます。\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(
            &src[diags[0].span.start as usize..diags[0].span.end as usize],
            " "
        );
        assert_eq!(
            fixed(src),
            "どう操作したらよいのか？　という疑問に答えます。\n"
        );
    }

    #[test]
    fn accepts_full_width_space_and_end_of_sentence() {
        let rule = JaSpaceAfterQuestion::new();
        assert!(diagnose(&rule, "質問ですか？　答えです。\n").is_empty());
        assert!(diagnose(&rule, "オプションを変更しますか？\n").is_empty());
        assert!(diagnose(&rule, "本当？？\n").is_empty());
        assert!(diagnose(&rule, "本当？！\n").is_empty());
        assert!(diagnose(&rule, "本当？」と聞いた。\n").is_empty());
    }

    #[test]
    fn closing_punctuation_and_exclamation_question_need_no_space() {
        let rule = JaSpaceAfterQuestion::new();
        for src in [
            "「本当？」という。\n",
            "「本当？」（補足）\n",
            "「本当？」）\n",
            "「本当？」。\n",
            "「本当？」、続く。\n",
            "本当？！続く。\n",
        ] {
            assert!(
                diagnose(&rule, src).is_empty(),
                "unexpected diagnostic: {src}"
            );
        }
    }

    #[test]
    fn english_query_marks_are_not_targeted() {
        let rule = JaSpaceAfterQuestion::new();
        assert!(diagnose(&rule, "Does the reader understand the document?\n").is_empty());
        assert!(diagnose(&rule, "Is it ready? yes.\n").is_empty());
    }

    #[test]
    fn code_blocks_and_inline_code_are_ignored() {
        let rule = JaSpaceAfterQuestion::new();
        let src = "```\n質問？続く。\n```\n\n`質問？続く。`\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn urls_are_not_damaged() {
        let rule = JaSpaceAfterQuestion::new();
        let src = "詳細は https://example.com/a?b=1 を参照。\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn multibyte_offsets_are_absolute() {
        let rule = JaSpaceAfterQuestion::new();
        let src = "日本語？続き\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        // "日本語" = 9 bytes, "？" = 3 bytes, insertion at byte 12.
        assert_eq!((diags[0].span.start, diags[0].span.end), (12, 12));
    }
}
