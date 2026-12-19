//! `ul-indent` (MD007) — flag unordered list items not indented by the configured number of
//! spaces per nesting level.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, first_non_ws};

/// The rule id.
pub const ID: &str = "ul-indent";

/// Flags unordered list items whose indentation deviates from `indent` per nesting level.
pub struct UlIndent {
    meta: RuleMeta,
    indent: usize,
    start_indented: bool,
    start_indent: usize,
}

impl UlIndent {
    /// Construct the rule with default options (`indent: 2`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`indent`, `start_indented`, `start_indent`).
    pub fn from_options(options: &Value) -> Self {
        let indent = options.get("indent").and_then(Value::as_u64).unwrap_or(2) as usize;
        let start_indented = options
            .get("start_indented")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let start_indent = options
            .get("start_indent")
            .and_then(Value::as_u64)
            .unwrap_or(indent as u64) as usize;
        UlIndent {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST]),
            indent,
            start_indented,
            start_indent,
        }
    }
}

impl Default for UlIndent {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `list` is an unordered list (its first item is not numbered).
fn is_unordered(list: NodeRef<'_>) -> bool {
    list.first_child()
        .filter(|c| c.kind() == NodeKind::LIST_ITEM)
        .and_then(|item| first_non_ws(item.text()))
        .is_some_and(|c| !c.is_ascii_digit())
}

/// The 0-based column of a list item's marker in the document, measured from the start of its
/// line after removing any blockquote `>` prefixes (which markdownlint subtracts).
fn item_indent(map: &LineMap<'_>, item: NodeRef<'_>) -> usize {
    let line = map.line_of(item.span().start);
    let line_start = map.line_start(line);
    // The marker is the first non-whitespace char of the item's first line (its span may start
    // with the whitespace that precedes the marker, e.g. for shallowly nested items).
    let first_line = item.text().lines().next().unwrap_or("");
    let marker_col = item.span().start as usize + leading_ws(first_line) - line_start;
    marker_col - blockquote_prefix_len(map, item, line)
}

/// The byte length of the blockquote prefix (`> `) on the item's line for the deepest
/// blockquote ancestor, or 0 when the item is not inside a blockquote.
fn blockquote_prefix_len(map: &LineMap<'_>, item: NodeRef<'_>, line: usize) -> usize {
    let mut quote: Option<NodeRef<'_>> = None;
    let mut cur = item.parent();
    while let Some(node) = cur {
        if node.kind() == NodeKind::BLOCKQUOTE {
            quote = Some(node);
        }
        cur = node.parent();
    }
    let Some(quote) = quote else {
        return 0;
    };
    // The blockquote's `>` sits at a fixed column across all its lines; take it from the start
    // of the quote's own span.
    let quote_line = map.line_of(quote.span().start);
    let quote_col = quote.span().start as usize - map.line_start(quote_line);
    let after = map.line(line).chars().nth(quote_col + 1);
    1 + usize::from(after == Some(' '))
}

/// The number of leading whitespace bytes on the first line of `text`.
fn leading_ws(text: &str) -> usize {
    text.lines()
        .next()
        .unwrap_or("")
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

impl Rule for UlIndent {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, list: NodeRef<'ast>, cx: &mut Context<'ast>) {
        if !is_unordered(list) {
            return;
        }
        // Nesting depth: the number of unordered list ancestors. A list nested inside an
        // ordered list is skipped entirely (ordered indentation interferes).
        let mut nesting = 0usize;
        let mut cur = list.parent();
        while let Some(node) = cur {
            if node.kind() == NodeKind::LIST {
                if !is_unordered(node) {
                    return;
                }
                nesting += 1;
            }
            cur = node.parent();
        }
        let expected = (if self.start_indented {
            self.start_indent
        } else {
            0
        }) + nesting * self.indent;
        // Spans are document-absolute, so the line map must cover the whole document.
        let mut root = list;
        while let Some(parent) = root.parent() {
            root = parent;
        }
        let map = LineMap::new(root.text());
        for item in list.children().filter(|c| c.kind() == NodeKind::LIST_ITEM) {
            let actual = item_indent(&map, item);
            if actual != expected {
                cx.report(
                    item.span(),
                    format!("List item indent should be {expected} space(s); found {actual}."),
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
    fn two_space_indent_passes() {
        let input = "- a\n  - b\n    - c\n";
        assert!(diagnose(&UlIndent::new(), input).is_empty());
    }

    #[test]
    fn three_space_indent_flagged() {
        let input = "- a\n   - b\n";
        let diags = diagnose(&UlIndent::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn four_space_indent_option() {
        let rule = UlIndent::from_options(&serde_json::json!({ "indent": 4 }));
        let input = "- a\n    - b\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn ordered_parent_skips_the_check() {
        let input = "1. a\n   - b\n";
        assert!(diagnose(&UlIndent::new(), input).is_empty());
    }

    #[test]
    fn start_indented_option() {
        let rule = UlIndent::from_options(&serde_json::json!({ "start_indented": true }));
        let input = "  - a\n    - b\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
