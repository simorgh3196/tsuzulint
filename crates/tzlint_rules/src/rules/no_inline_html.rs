//! `no-inline-html` (MD033) — flag inline HTML elements.
//!
//! Mirrors markdownlint: opening tags whose element is not in `allowed_elements` are
//! flagged; inside tables the `table_allowed_elements` list applies (defaulting to
//! `allowed_elements`). Closing tags, comments and declarations are not flagged.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{html_tags, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "no-inline-html";

/// Flags HTML elements that are not in the allowed lists.
pub struct NoInlineHtml {
    meta: RuleMeta,
    allowed_elements: Vec<String>,
    table_allowed_elements: Vec<String>,
}

impl NoInlineHtml {
    /// Construct the rule with default options (no elements allowed).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`allowed_elements`, `table_allowed_elements`).
    pub fn from_options(options: &Value) -> Self {
        let list = |key: &str| -> Vec<String> {
            options
                .get(key)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.to_ascii_lowercase())
                        .collect()
                })
                .unwrap_or_default()
        };
        let allowed_elements = list("allowed_elements");
        // Backward compatibility: `table_allowed_elements` defaults to `allowed_elements`.
        let table_allowed_elements = if options.get("table_allowed_elements").is_some() {
            list("table_allowed_elements")
        } else {
            allowed_elements.clone()
        };
        NoInlineHtml {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            allowed_elements,
            table_allowed_elements,
        }
    }
}

impl Default for NoInlineHtml {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `node` has a `TABLE` ancestor.
fn in_table<'ast>(node: NodeRef<'ast>) -> bool {
    let mut parent = node.parent();
    while let Some(p) = parent {
        if p.kind() == NodeKind::TABLE {
            return true;
        }
        parent = p.parent();
    }
    false
}

impl Rule for NoInlineHtml {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        for html in nodes_of_kind_cx(root, NodeKind::HTML, cx) {
            let in_table = in_table(html);
            let allowed = if in_table {
                &self.table_allowed_elements
            } else {
                &self.allowed_elements
            };
            for (name, close, start, end) in html_tags(html.text()) {
                if close {
                    continue;
                }
                if allowed.contains(&name) {
                    continue;
                }
                let base = html.span().start as usize;
                cx.report(
                    tzlint_ast::Span::new((base + start) as u32, (base + end) as u32),
                    format!("Element: {name}"),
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
    fn html_element_flagged() {
        let input = "<div>content</div>\n";
        let diags = diagnose(&NoInlineHtml::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("div"));
    }

    #[test]
    fn comment_contents_are_not_elements() {
        assert!(diagnose(&NoInlineHtml::new(), "<!-- <b> <i> -->\n").is_empty());
        assert!(diagnose(&NoInlineHtml::new(), "<!-- > <span> -->\n").is_empty());
    }

    #[test]
    fn closing_tag_not_flagged_separately() {
        let input = "<div>x</div>\n";
        // Only the opening `<div>` is flagged; `</div>` is a closing tag.
        assert_eq!(diagnose(&NoInlineHtml::new(), input).len(), 1);
    }

    #[test]
    fn allowed_element_passes() {
        let rule = NoInlineHtml::from_options(&serde_json::json!({ "allowed_elements": ["div"] }));
        let input = "<div>x</div>\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn multiple_tags_flagged() {
        let input = "<div><span>x</span></div>\n";
        assert_eq!(diagnose(&NoInlineHtml::new(), input).len(), 2);
    }

    #[test]
    fn table_allowed_elements_apply_inside_tables() {
        let rule = NoInlineHtml::from_options(&serde_json::json!({
            "allowed_elements": [],
            "table_allowed_elements": ["span"]
        }));
        let input = "| a | b |\n| - | - |\n| <span>x</span> | b |\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn html_in_table_flagged_without_table_allowance() {
        let input = "| a |\n| - |\n| <b>x</b> |\n";
        assert_eq!(diagnose(&NoInlineHtml::new(), input).len(), 1);
    }

    #[test]
    fn comments_and_declarations_pass() {
        let input = "<!-- comment -->\n\n<!DOCTYPE html>\n";
        assert!(diagnose(&NoInlineHtml::new(), input).is_empty());
    }
}
