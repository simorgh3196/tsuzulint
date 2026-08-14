//! `blanks-around-lists` (MD032) — flag lists not surrounded by blank lines.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, nodes_of_kind};

/// The rule id.
pub const ID: &str = "blanks-around-lists";

/// Flags lists (of any kind) not preceded and/or followed by a blank line.
pub struct BlanksAroundLists {
    meta: RuleMeta,
}

impl BlanksAroundLists {
    /// Construct the rule.
    pub fn new() -> Self {
        BlanksAroundLists {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for BlanksAroundLists {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for BlanksAroundLists {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::new(text);
        for list in nodes_of_kind(root, NodeKind::LIST) {
            // Only top-level lists (not nested inside another list).
            let mut is_nested = false;
            let mut cur = list.parent();
            while let Some(node) = cur {
                if node.kind() == NodeKind::LIST {
                    is_nested = true;
                    break;
                }
                cur = node.parent();
            }
            if is_nested {
                continue;
            }
            let start_line = map.line_of(list.span().start);
            if start_line > 0 && !map.is_blank(start_line - 1) {
                cx.report(list.span(), "List should be preceded by a blank line.");
            }
            let end_line = map.line_of(list.span().end.saturating_sub(1));
            let below = end_line + 1;
            if below < map.count() && !map.is_blank(below) {
                cx.report(list.span(), "List should be followed by a blank line.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn blank_lines_around_list_pass() {
        let input = "text\n\n- a\n- b\n\nmore\n";
        assert!(diagnose(&BlanksAroundLists::new(), input).is_empty());
    }

    #[test]
    fn list_directly_after_text_flagged() {
        let input = "text\n- a\n";
        let diags = diagnose(&BlanksAroundLists::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn list_directly_before_text_flagged() {
        // A heading terminates the list (plain text after it would be a lazy continuation).
        let input = "- a\n- b\n# h\n";
        let diags = diagnose(&BlanksAroundLists::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn document_start_and_end_are_exempt() {
        let input = "- a\n- b\n";
        assert!(diagnose(&BlanksAroundLists::new(), input).is_empty());
    }

    #[test]
    fn nested_lists_are_not_checked() {
        let input = "- a\n  - b\n- c\n";
        // The outer list spans the whole block; a nested list inside an item is skipped.
        let diags = diagnose(&BlanksAroundLists::new(), input);
        assert!(diags.len() <= 1);
    }
}
