//! `ul-start-left` (MD006) — flag top-level bulleted lists that do not start at the
//! beginning of the line.
//!
//! **Deprecated** in markdownlint (superseded by `ul-indent`/MD007) and disabled by default;
//! implemented for backward compatibility so existing `MD006`/`ul-start-left` config keeps
//! working. A top-level unordered list whose marker column is indented is flagged on every
//! item line. Nested lists are exempt.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, leading_ws, list_marker_char, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "ul-start-left";

/// Flags indented top-level unordered list items.
pub struct UlStartLeft {
    meta: RuleMeta,
}

impl UlStartLeft {
    /// Construct the rule.
    pub fn new() -> Self {
        UlStartLeft {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).default_off(),
        }
    }
}

impl Default for UlStartLeft {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `list` is nested inside another list.
fn is_nested<'ast>(list: NodeRef<'ast>) -> bool {
    let mut parent = list.parent();
    while let Some(p) = parent {
        if p.kind() == NodeKind::LIST {
            return true;
        }
        parent = p.parent();
    }
    false
}

impl Rule for UlStartLeft {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let map = LineMap::from_context(root, cx);
        for list in nodes_of_kind_cx(root, NodeKind::LIST, cx) {
            if is_nested(list) {
                continue;
            }
            // Unordered: the first item's marker is a bullet character.
            let first_item = list.children().find(|c| c.kind() == NodeKind::LIST_ITEM);
            let unordered = first_item
                .and_then(|item| list_marker_char(item.text()))
                .is_some_and(|marker| matches!(marker, '-' | '+' | '*'));
            if !unordered {
                continue;
            }
            let indent = leading_ws(list.text());
            if indent == 0 {
                continue;
            }
            for item in list.children().filter(|c| c.kind() == NodeKind::LIST_ITEM) {
                let line = map.line_of(item.span().start);
                let line_start = map.line_start(line);
                let line_end = line_start + map.line(line).len();
                cx.report(
                    tzlint_ast::Span::new(line_start as u32, line_end as u32),
                    format!("Expected: 0; Actual: {indent}"),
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
    fn left_aligned_list_passes() {
        let input = "- a\n- b\n";
        assert!(diagnose(&UlStartLeft::new(), input).is_empty());
    }

    #[test]
    fn indented_top_level_list_flagged() {
        let input = "  - a\n  - b\n";
        let diags = diagnose(&UlStartLeft::new(), input);
        assert_eq!(diags.len(), 2);
        assert!(diags[0].message.contains("Expected: 0"));
    }

    #[test]
    fn nested_list_is_exempt() {
        let input = "- a\n  - b\n";
        assert!(diagnose(&UlStartLeft::new(), input).is_empty());
    }

    #[test]
    fn empty_first_item_is_still_unordered() {
        let input = "  -\n  - a\n";
        let diags = diagnose(&UlStartLeft::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn indented_ordered_list_is_exempt() {
        let input = "  1. a\n";
        assert!(diagnose(&UlStartLeft::new(), input).is_empty());
    }
}
