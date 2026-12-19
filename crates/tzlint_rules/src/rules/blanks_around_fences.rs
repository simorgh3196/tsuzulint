//! `blanks-around-fences` (MD031) — flag fenced code blocks not surrounded by blank lines.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, has_ancestor, nodes_of_kind};

/// The rule id.
pub const ID: &str = "blanks-around-fences";

/// Flags fenced code blocks that lack a blank line before and/or after.
pub struct BlanksAroundFences {
    meta: RuleMeta,
    list_items: bool,
}

impl BlanksAroundFences {
    /// Construct the rule with default options (`list_items: true`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`list_items`).
    pub fn from_options(options: &Value) -> Self {
        let list_items = options
            .get("list_items")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        BlanksAroundFences {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            list_items,
        }
    }
}

impl Default for BlanksAroundFences {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `node` is inside a list.
fn in_list(node: NodeRef<'_>) -> bool {
    has_ancestor(node, NodeKind::LIST)
}

impl Rule for BlanksAroundFences {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::new(text);
        for code in nodes_of_kind(root, NodeKind::CODE) {
            let code_text = code.text();
            let trimmed = code_text.trim_start();
            if !(trimmed.starts_with("```") || trimmed.starts_with("~~~")) {
                continue; // indented code blocks have no fences
            }
            if !self.list_items && in_list(code) {
                continue;
            }
            let start_line = map.line_of(code.span().start);
            if start_line > 0 && !map.is_blank(start_line - 1) {
                cx.report(
                    code.span(),
                    "Fenced code block should be preceded by a blank line.",
                );
            }
            let end_line = map.line_of(code.span().end.saturating_sub(1));
            let below = end_line + 1;
            if below < map.count() && !map.is_blank(below) {
                cx.report(
                    code.span(),
                    "Fenced code block should be followed by a blank line.",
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
    fn blank_lines_around_fence_pass() {
        let input = "text\n\n```rust\ncode\n```\n\nmore\n";
        assert!(diagnose(&BlanksAroundFences::new(), input).is_empty());
    }

    #[test]
    fn fence_after_text_flagged() {
        let input = "text\n```rust\ncode\n```\n";
        let diags = diagnose(&BlanksAroundFences::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn text_after_fence_flagged() {
        let input = "```rust\ncode\n```\ntext\n";
        let diags = diagnose(&BlanksAroundFences::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn document_start_and_end_are_exempt() {
        let input = "```rust\ncode\n```\n";
        assert!(diagnose(&BlanksAroundFences::new(), input).is_empty());
    }

    #[test]
    fn blockquote_marker_only_lines_count_as_blank() {
        let input = "> text\n>\n> ```rust\n> code\n> ```\n>\n> more\n";
        assert!(diagnose(&BlanksAroundFences::new(), input).is_empty());
    }

    #[test]
    fn list_items_false_skips_fences_in_lists() {
        let rule = BlanksAroundFences::from_options(&serde_json::json!({ "list_items": false }));
        let input = "- item\n  ```rust\n  code\n  ```\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
