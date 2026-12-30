//! `hr-style` (MD035) — flag horizontal rules that do not match the configured (or first)
//! style.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind_cx;

/// The rule id.
pub const ID: &str = "hr-style";

/// Flags horizontal rules whose text does not match the configured (or first) style.
pub struct HrStyle {
    meta: RuleMeta,
    style: String,
}

impl HrStyle {
    /// Construct the rule with default options (`style: \"consistent\"`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`style`).
    pub fn from_options(options: &Value) -> Self {
        let style = options
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("consistent")
            .trim()
            .to_string();
        HrStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            style,
        }
    }
}

impl Default for HrStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HrStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut style = self.style.clone();
        for hr in nodes_of_kind_cx(root, NodeKind::THEMATIC_BREAK, cx) {
            let actual = hr.text().trim();
            if style == "consistent" {
                style = actual.to_string();
            }
            if actual != style {
                cx.report(hr.span(), format!("Expected: {style}; Actual: {actual}"));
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
        let input = "---\n\n---\n";
        assert!(diagnose(&HrStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_styles_flagged() {
        let input = "---\n\n***\n";
        let diags = diagnose(&HrStyle::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Expected: ---"));
    }

    #[test]
    fn explicit_style_flags_differing() {
        let rule = HrStyle::from_options(&serde_json::json!({ "style": "***" }));
        let input = "---\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }
}
