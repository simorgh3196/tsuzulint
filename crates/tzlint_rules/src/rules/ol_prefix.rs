//! `ol-prefix` (MD029) — flag ordered list items whose number does not follow the configured
//! style (`one` = all 1, `ordered` = 1/2/3, `zero` = all 0, `one_or_ordered` = auto-detect).

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::ordered_item_number;

/// The rule id.
pub const ID: &str = "ol-prefix";

/// Flags ordered list items whose numeric prefix deviates from the configured style.
pub struct OlPrefix {
    meta: RuleMeta,
    style: String,
}

impl OlPrefix {
    /// Construct the rule with default options (`style: "one_or_ordered"`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`style`).
    pub fn from_options(options: &Value) -> Self {
        let style = options
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("one_or_ordered")
            .to_string();
        OlPrefix {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST]),
            style,
        }
    }
}

impl Default for OlPrefix {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for OlPrefix {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, list: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let items: Vec<(NodeRef, u32)> = list
            .children()
            .filter(|c| c.kind() == NodeKind::LIST_ITEM)
            .filter_map(|item| ordered_item_number(item.text()).map(|(number, _)| (item, number)))
            .collect();
        if items.is_empty() {
            return;
        }
        let Some(&(_, first_number)) = items.first() else {
            return;
        };
        let incrementing = if items.len() > 1 {
            items
                .get(1)
                .is_some_and(|&(_, number)| number != 1 || first_number == 0)
        } else {
            false
        };
        // Effective style: an explicit `one`/`ordered`/`zero`, else auto-detect.
        let mut expected = match self.style.as_str() {
            "one" => 1u32,
            "zero" => 0u32,
            "ordered" => {
                if first_number == 0 {
                    0
                } else {
                    1
                }
            }
            _ => {
                if incrementing {
                    if first_number == 0 { 0 } else { 1 }
                } else {
                    1
                }
            }
        };
        let ordered_style = match self.style.as_str() {
            "ordered" => true,
            "one" | "zero" => false,
            _ => incrementing,
        };
        for (item, number) in items {
            if number != expected {
                cx.report(
                    item.span(),
                    format!("Ordered list item prefix should be {expected}; found {number}."),
                );
            }
            if ordered_style {
                expected += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn one_style_default_detects_sequences() {
        let input = "1. a\n2. b\n3. c\n";
        assert!(diagnose(&OlPrefix::new(), input).is_empty());
        let input = "1. a\n1. b\n1. c\n";
        assert!(diagnose(&OlPrefix::new(), input).is_empty());
    }

    #[test]
    fn skipped_number_flagged() {
        let input = "1. a\n3. b\n";
        let diags = diagnose(&OlPrefix::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn one_style_requires_all_ones() {
        let rule = OlPrefix::from_options(&serde_json::json!({ "style": "one" }));
        let input = "1. a\n2. b\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn zero_style_requires_all_zeroes() {
        let rule = OlPrefix::from_options(&serde_json::json!({ "style": "zero" }));
        let input = "0. a\n0. b\n";
        assert!(diagnose(&rule, input).is_empty());
        let input = "0. a\n1. b\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn zero_started_sequence_is_ordered() {
        let input = "0. a\n1. b\n2. c\n";
        assert!(diagnose(&OlPrefix::new(), input).is_empty());
    }
}
