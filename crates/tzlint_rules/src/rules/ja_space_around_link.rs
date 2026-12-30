//! `ja-space-around-link` — enforce (or forbid) a single ASCII space between an inline link and
//! adjacent Japanese characters.
//!
//! Ported from `textlint-rule-ja-space-around-link` (off-preset / opt-in). `before` and `after`
//! each default to `false` (no space around links). With `before: true` / `after: true`, a space
//! is required when the adjacent character is Japanese; otherwise a single ASCII space between
//! the link and a Japanese character is removed.

use serde_json::Value;
use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

use crate::util::{is_japanese_char, next_char, prev_char};

/// The rule id.
pub const ID: &str = "ja-space-around-link";

const MESSAGE_BEFORE_NEED: &str = "リンクの前にスペースを入れてください。";
const MESSAGE_BEFORE_NO: &str = "リンクの前にスペースを入れません。";
const MESSAGE_AFTER_NEED: &str = "リンクの後にスペースを入れてください。";
const MESSAGE_AFTER_NO: &str = "リンクの後にスペースを入れません。";

/// Enforces spacing between inline links and adjacent Japanese characters.
pub struct JaSpaceAroundLink {
    meta: RuleMeta,
    before: bool,
    after: bool,
}

impl JaSpaceAroundLink {
    /// Construct with the defaults: `before: false`, `after: false`.
    pub fn new() -> Self {
        Self {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LINK])
                .for_language(Lang::JA)
                .default_off(),
            before: false,
            after: false,
        }
    }

    /// Construct from config `options`, leniently: `before` and `after` are booleans (default
    /// `false`).
    pub fn from_options(options: &Value) -> Self {
        let mut rule = Self::new();
        if let Some(before) = options.get("before").and_then(Value::as_bool) {
            rule.before = before;
        }
        if let Some(after) = options.get("after").and_then(Value::as_bool) {
            rule.after = after;
        }
        rule
    }
}

impl Default for JaSpaceAroundLink {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for JaSpaceAroundLink {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let span = node.span();
        let parent = node.parent().map(|parent| parent.span()).unwrap_or(span);
        let text = cx.ast().text();
        let start = span.start as usize;
        let end = span.end as usize;
        let parent_start = parent.start as usize;
        let parent_end = parent.end as usize;

        // Before the link.
        if start > parent_start
            && let Some((prev_start, prev_c)) = prev_char(text, start)
            && !matches!(prev_c, '\n' | '\r')
        {
            if self.before {
                if is_japanese_char(prev_c) {
                    let insert_at = span.start;
                    let insert = Span::new(insert_at, insert_at);
                    cx.report_with_fixes(insert, MESSAGE_BEFORE_NEED, [Fix::replace(insert, " ")]);
                }
            } else if prev_c == ' '
                && prev_start > parent_start
                && let Some((_, before_space)) = prev_char(text, prev_start)
                && !matches!(before_space, '\n' | '\r')
                && is_japanese_char(before_space)
            {
                let space = Span::new(prev_start as u32, start as u32);
                cx.report_with_fixes(space, MESSAGE_BEFORE_NO, [Fix::delete(space)]);
            }
        }

        // After the link.
        if end < parent_end
            && let Some((_, next_c)) = next_char(text, end)
            && !matches!(next_c, '\n' | '\r')
        {
            if self.after {
                if is_japanese_char(next_c) {
                    let insert = Span::new(span.end, span.end);
                    cx.report_with_fixes(insert, MESSAGE_AFTER_NEED, [Fix::replace(insert, " ")]);
                }
            } else if next_c == ' '
                && end.saturating_add(1) < parent_end
                && let Some((_, after_space)) = next_char(text, end.saturating_add(1))
                && !matches!(after_space, '\n' | '\r')
                && is_japanese_char(after_space)
            {
                let space = Span::new(span.end, (end.saturating_add(1)) as u32);
                cx.report_with_fixes(space, MESSAGE_AFTER_NO, [Fix::delete(space)]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;
    use serde_json::json;

    fn fixed(rule: &dyn Rule, source: &str) -> String {
        let diags = diagnose(rule, source);
        tzlint_core::apply_fixes(source, &diags).output
    }

    #[test]
    fn default_forbids_spaces_around_links() {
        let rule = JaSpaceAroundLink::new();
        let src = "これは [README](./README.md) おかしい\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(fixed(&rule, src), "これは[README](./README.md)おかしい\n");
    }

    #[test]
    fn default_accepts_tight_links_and_english_neighbors() {
        let rule = JaSpaceAroundLink::new();
        assert!(diagnose(&rule, "これは[README](./README.md)おかしい\n").is_empty());
        assert!(diagnose(&rule, "[README](./README.md) is good in english text.\n").is_empty());
        assert!(diagnose(&rule, "English[README](./README.md)text\n").is_empty());
    }

    #[test]
    fn before_and_after_options_control_each_side_independently() {
        let before_only =
            JaSpaceAroundLink::from_options(&json!({ "before": true, "after": false }));
        let src = "これは [README](./README.md) おかしい\n";
        let diags = diagnose(&before_only, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, MESSAGE_AFTER_NO);
        assert_eq!(
            fixed(&before_only, src),
            "これは [README](./README.md)おかしい\n"
        );

        let after_only =
            JaSpaceAroundLink::from_options(&json!({ "before": false, "after": true }));
        let diags = diagnose(&after_only, src);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, MESSAGE_BEFORE_NO);
        assert_eq!(
            fixed(&after_only, src),
            "これは[README](./README.md) おかしい\n"
        );
    }

    #[test]
    fn requiring_spaces_inserts_missing_ones() {
        let rule = JaSpaceAroundLink::from_options(&json!({ "before": true, "after": true }));
        let src = "これは[README](./README.md)おかしい\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(fixed(&rule, src), "これは [README](./README.md) おかしい\n");
        assert!(diagnose(&rule, "これは [README](./README.md) おかしい\n").is_empty());
    }

    #[test]
    fn link_labels_with_markup_and_references_are_handled() {
        let rule = JaSpaceAroundLink::from_options(&json!({ "before": true, "after": true }));
        let src = "これは[`README`](./README.md)おかしい\n";
        assert_eq!(
            fixed(&rule, src),
            "これは [`README`](./README.md) おかしい\n"
        );
    }

    #[test]
    fn code_blocks_and_urls_are_ignored() {
        let rule = JaSpaceAroundLink::from_options(&json!({ "before": true, "after": true }));
        let src = "```\nこれは[README](./README.md)おかしい\n```\n\nhttps://example.com\n";
        assert!(diagnose(&rule, src).is_empty());
    }

    #[test]
    fn multibyte_offsets_span_the_removed_space() {
        let rule = JaSpaceAroundLink::new();
        let src = "日本語 [x](u) です\n";
        let diags = diagnose(&rule, src);
        assert_eq!(diags.len(), 2, "{diags:?}");
        for diag in &diags {
            assert_eq!(&src[diag.span.start as usize..diag.span.end as usize], " ");
        }
    }

    #[test]
    fn a_link_at_the_start_or_end_has_no_outer_neighbor() {
        let rule = JaSpaceAroundLink::from_options(&json!({ "before": true, "after": true }));
        assert!(diagnose(&rule, "[x](u)\n").is_empty());
        assert!(diagnose(&rule, "これは [x](u)\n").is_empty());
    }
}
