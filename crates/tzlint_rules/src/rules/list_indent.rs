//! `list-indent` (MD005) — flag list items at the same level with inconsistent indentation.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{first_non_ws, leading_ws};

/// The rule id.
pub const ID: &str = "list-indent";

/// Flags list items whose indentation does not match the first item of their list.
pub struct ListIndent {
    meta: RuleMeta,
}

impl ListIndent {
    /// Construct the rule.
    pub fn new() -> Self {
        ListIndent {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST]),
        }
    }
}

impl Default for ListIndent {
    fn default() -> Self {
        Self::new()
    }
}

/// The marker length of an ordered list item (`1.` → 2, `10)` → 3), or `None` for unordered.
fn ordered_marker_len(text: &str) -> Option<usize> {
    let line = text.lines().next().unwrap_or("");
    let trimmed = line.trim_start();
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let sep = trimmed.get(digits..)?.chars().next()?;
    if matches!(sep, '.' | ')') {
        Some(digits + sep.len_utf8())
    } else {
        None
    }
}

impl Rule for ListIndent {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, list: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let items: Vec<NodeRef> = list
            .children()
            .filter(|c| c.kind() == NodeKind::LIST_ITEM)
            .collect();
        if items.is_empty() {
            return;
        }
        let list_text = list.text();
        let expected_indent = leading_ws(list_text);
        let ordered = items
            .first()
            .is_some_and(|item| first_non_ws(item.text()).is_some_and(|c| c.is_ascii_digit()));
        if !ordered {
            for item in &items {
                let actual_indent = leading_ws(item.text());
                if actual_indent != expected_indent {
                    cx.report(
                        item.span(),
                        format!(
                            "List item indent should be {expected_indent} space(s); found {actual_indent}."
                        ),
                    );
                }
            }
            return;
        }
        // Ordered lists additionally support right-aligned markers: all items either share the
        // starting indent or share the marker end column.
        let mut expected_end: Option<usize> = None;
        let mut end_matching = false;
        for item in &items {
            let actual_indent = leading_ws(item.text());
            let Some(marker_len) = ordered_marker_len(item.text()) else {
                continue;
            };
            let actual_end = actual_indent + marker_len;
            if expected_end.is_none() {
                expected_end = Some(actual_end);
            }
            if expected_indent != actual_indent || end_matching {
                if expected_end == Some(actual_end) {
                    end_matching = true;
                } else {
                    cx.report(
                        item.span(),
                        format!(
                            "List item indent should be {expected_indent} space(s); found {actual_indent}."
                        ),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn aligned_items_pass() {
        let input = "- a\n- b\n- c\n";
        assert!(diagnose(&ListIndent::new(), input).is_empty());
    }

    #[test]
    fn misaligned_item_flagged() {
        // Same-level ordered items at different start columns are flagged; misaligned
        // unordered items are parsed as separate lists, so they cannot be compared.
        let input = "1. a\n 9. b\n";
        let diags = diagnose(&ListIndent::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn ordered_aligned_pass() {
        let input = "1. a\n2. b\n3. c\n";
        assert!(diagnose(&ListIndent::new(), input).is_empty());
    }

    #[test]
    fn ordered_right_aligned_pass() {
        let input = "8. a\n9. b\n10. c\n";
        assert!(diagnose(&ListIndent::new(), input).is_empty());
    }
}
