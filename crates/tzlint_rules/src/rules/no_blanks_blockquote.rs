//! `no-blanks-blockquote` (MD028) — flag two blockquotes separated only by blank lines.

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, nodes_of_kind};

/// The rule id.
pub const ID: &str = "no-blanks-blockquote";

/// Flags blank lines sitting between two blockquote blocks.
pub struct NoBlanksBlockquote {
    meta: RuleMeta,
}

impl NoBlanksBlockquote {
    /// Construct the rule.
    pub fn new() -> Self {
        NoBlanksBlockquote {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoBlanksBlockquote {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoBlanksBlockquote {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::new(text);
        let blockquotes: Vec<NodeRef> = nodes_of_kind(root, NodeKind::BLOCKQUOTE).collect();
        for (i, quote) in blockquotes.iter().enumerate() {
            let Some(next) = blockquotes.get(i + 1) else {
                continue;
            };
            // Only adjacent siblings.
            if quote.next_sibling().map(|s| s.id()) != Some(next.id()) {
                continue;
            }
            let gap_start = quote.span().end as usize;
            let gap_end = next.span().start as usize;
            let gap = &text[gap_start..gap_end];
            if gap.is_empty() || !gap.lines().all(|l| l.trim().is_empty()) {
                continue;
            }
            // Report each blank line in the gap (the gap's first line is the quote's own last
            // line, which is never blank here).
            let start_line = map.line_of(gap_start as u32);
            let end_line = map.line_of(gap_end.saturating_sub(1) as u32);
            for line in start_line..=end_line {
                if !map.is_blank(line) {
                    continue;
                }
                let start = map.line_start(line) as u32;
                let end = map.line_start(line + 1) as u32;
                cx.report(
                    Span::new(start, end),
                    "Blank line inside blockquote (two blockquotes separated only by blank lines).",
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn single_blockquote_passes() {
        let input = "> one\n>\n> two\n";
        assert!(diagnose(&NoBlanksBlockquote::new(), input).is_empty());
    }

    #[test]
    fn two_blockquotes_with_blank_line_flagged() {
        let input = "> one\n\n> two\n";
        let diags = diagnose(&NoBlanksBlockquote::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn blockquotes_with_text_between_pass() {
        let input = "> one\n\nplain text\n\n> two\n";
        assert!(diagnose(&NoBlanksBlockquote::new(), input).is_empty());
    }

    #[test]
    fn two_blank_lines_flagged_twice() {
        let input = "> one\n\n\n> two\n";
        let diags = diagnose(&NoBlanksBlockquote::new(), input);
        assert_eq!(diags.len(), 2);
    }
}
