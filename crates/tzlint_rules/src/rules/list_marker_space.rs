//! `list-marker-space` (MD030) — flag the wrong number of spaces after a list marker.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, item_marker, list_marker_char};

/// The rule id.
pub const ID: &str = "list-marker-space";

/// Flags list items whose marker-to-content spacing deviates from the configured count.
pub struct ListMarkerSpace {
    meta: RuleMeta,
    ul_single: usize,
    ol_single: usize,
    ul_multi: usize,
    ol_multi: usize,
}

impl ListMarkerSpace {
    /// Construct the rule with default options (1 space everywhere).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options.
    pub fn from_options(options: &Value) -> Self {
        let num = |key: &str, default: usize| {
            options
                .get(key)
                .and_then(Value::as_u64)
                .unwrap_or(default as u64) as usize
        };
        ListMarkerSpace {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST]),
            ul_single: num("ul_single", 1),
            ol_single: num("ol_single", 1),
            ul_multi: num("ul_multi", 1),
            ol_multi: num("ol_multi", 1),
        }
    }
}

impl Default for ListMarkerSpace {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for ListMarkerSpace {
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
        let ordered = items
            .first()
            .and_then(|item| list_marker_char(item.text()))
            .is_some_and(|m| m.is_ascii_digit());
        // A list is "single-line" when its line span equals its item count (every item is one
        // line of content). The map is over `list.text()`, so offsets must be list-relative:
        // the span length, not the document-absolute span.
        let map = LineMap::new(list.text());
        let start_line = map.line_of(0);
        let end_line = map.line_of((list.span().end - list.span().start).saturating_sub(1));
        let all_single_line = end_line.saturating_sub(start_line) + 1 == items.len();
        let expected = if ordered {
            if all_single_line {
                self.ol_single
            } else {
                self.ol_multi
            }
        } else if all_single_line {
            self.ul_single
        } else {
            self.ul_multi
        };
        for item in &items {
            let Some((_, spaces)) = item_marker(item.text()) else {
                continue;
            };
            if spaces != expected {
                cx.report(
                    item.span(),
                    format!(
                        "List marker should be followed by {expected} space(s); found {spaces}."
                    ),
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
    fn single_space_passes() {
        let input = "- a\n- b\n1. c\n1. d\n";
        assert!(diagnose(&ListMarkerSpace::new(), input).is_empty());
    }

    #[test]
    fn multiple_spaces_flagged() {
        let input = "-  a\n-   b\n";
        let diags = diagnose(&ListMarkerSpace::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn ordered_extra_space_flagged() {
        let input = "1.  a\n";
        let diags = diagnose(&ListMarkerSpace::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn list_after_paragraph_uses_single_line_settings() {
        let rule =
            ListMarkerSpace::from_options(&serde_json::json!({ "ul_single": 2, "ul_multi": 1 }));
        let input = "Some long paragraph text here.\n\n-  a\n-  b\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn empty_first_item_keeps_ordered_kind() {
        let rule =
            ListMarkerSpace::from_options(&serde_json::json!({ "ol_single": 2, "ul_single": 1 }));
        assert!(diagnose(&rule, "1.\n2.  b\n").is_empty());
    }

    #[test]
    fn custom_ul_single() {
        let rule = ListMarkerSpace::from_options(&serde_json::json!({ "ul_single": 2 }));
        let input = "-  a\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
