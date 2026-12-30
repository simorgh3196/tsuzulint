//! `ul-style` (MD004) — flag inconsistent unordered list marker styles.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{first_non_ws, nodes_in_document_order_cx};

/// The rule id.
pub const ID: &str = "ul-style";

/// Flags unordered list items whose marker style does not match the configured (or first)
/// marker style.
pub struct UlStyle {
    meta: RuleMeta,
    style: String,
}

impl UlStyle {
    /// Construct the rule with default options (`style: "consistent"`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`style`).
    pub fn from_options(options: &Value) -> Self {
        let style = options
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("consistent")
            .to_string();
        UlStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            style,
        }
    }
}

impl Default for UlStyle {
    fn default() -> Self {
        Self::new()
    }
}

fn marker_style(marker: char) -> &'static str {
    match marker {
        '-' => "dash",
        '+' => "plus",
        _ => "asterisk",
    }
}

/// The next marker style in markdownlint's sublist rotation (`dash → plus → asterisk`).
fn next_style(style: &str) -> &'static str {
    match style {
        "dash" => "plus",
        "plus" => "asterisk",
        _ => "dash",
    }
}

fn style_marker(style: &str) -> char {
    match style {
        "dash" => '-',
        "plus" => '+',
        _ => '*',
    }
}

impl Rule for UlStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut expected_style = self.style.clone();
        // Per-nesting-level expected style for the `sublist` option, keyed by nesting depth.
        let mut nesting_styles: Vec<Option<String>> = Vec::new();
        for list in nodes_in_document_order_cx(root, cx).filter(|n| n.kind() == NodeKind::LIST) {
            let Some(first_item) = list.first_child() else {
                continue;
            };
            if first_item.kind() != NodeKind::LIST_ITEM {
                continue;
            }
            // Ordered lists are handled by `ol-prefix` (MD029); skip them here.
            if first_non_ws(first_item.text()).is_some_and(|c| c.is_ascii_digit()) {
                continue;
            }
            // Nesting depth = the number of list ancestors (for the `sublist` option).
            let mut nesting = 0usize;
            let mut cur = list.parent();
            while let Some(node) = cur {
                if node.kind() == NodeKind::LIST {
                    nesting += 1;
                }
                cur = node.parent();
            }
            for item in list.children().filter(|c| c.kind() == NodeKind::LIST_ITEM) {
                let Some(marker) = first_non_ws(item.text()) else {
                    continue;
                };
                if marker.is_ascii_digit() {
                    continue;
                }
                let actual = marker_style(marker);
                if self.style == "sublist" {
                    if nesting_styles.len() <= nesting {
                        nesting_styles.resize(nesting + 1, None);
                    }
                    let parent_style = nesting
                        .checked_sub(1)
                        .and_then(|i| nesting_styles.get(i))
                        .and_then(|s| s.clone());
                    let current = nesting_styles.get(nesting).cloned().flatten();
                    if current.is_none() {
                        let style = if parent_style.as_deref() == Some(actual) {
                            next_style(actual).to_string()
                        } else {
                            actual.to_string()
                        };
                        if let Some(slot) = nesting_styles.get_mut(nesting) {
                            *slot = Some(style);
                        }
                    } else if let (Some(existing), Some(parent)) = (current, parent_style.clone())
                        && existing == parent
                    {
                        // The depth was recorded before its parent style was known; now
                        // that the parent is known, a stored style equal to the parent's
                        // violates the differs-from-parent requirement.
                        if let Some(slot) = nesting_styles.get_mut(nesting) {
                            *slot = Some(next_style(&parent).to_string());
                        }
                    }
                    expected_style = nesting_styles
                        .get(nesting)
                        .cloned()
                        .flatten()
                        .unwrap_or_else(|| actual.to_string());
                } else if expected_style == "consistent" {
                    expected_style = actual.to_string();
                }
                if actual != expected_style.as_str() {
                    cx.report(
                        item.span(),
                        format!(
                            "Expected: {}; Actual: {actual}",
                            style_marker(&expected_style)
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
    fn consistent_style_passes() {
        let input = "- a\n- b\n- c\n";
        assert!(diagnose(&UlStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_styles_flagged() {
        let input = "- a\n* b\n+ c\n";
        let diags = diagnose(&UlStyle::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn ordered_lists_are_ignored() {
        let input = "- a\n1. b\n- c\n";
        assert!(diagnose(&UlStyle::new(), input).is_empty());
    }

    #[test]
    fn explicit_dash_style() {
        let rule = UlStyle::from_options(&serde_json::json!({ "style": "dash" }));
        let input = "* a\n- b\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn sublist_parent_resolved_later_still_differs() {
        let rule = UlStyle::from_options(&serde_json::json!({ "style": "sublist" }));
        let input = "1. ordered\n   - first\n\n- outer\n  - child\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }

    #[test]
    fn sublist_style_differs_from_parent() {
        let rule = UlStyle::from_options(&serde_json::json!({ "style": "sublist" }));
        // The nested list uses a different marker than its parent.
        let input = "- parent\n  - child\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }
}
