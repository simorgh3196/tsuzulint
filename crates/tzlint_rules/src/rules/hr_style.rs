//! `hr-style` (MD035) — flag horizontal rule style inconsistency.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "hr-style";

/// Flags horizontal rules that do not match the specified style.
pub struct HrStyle {
    meta: RuleMeta,
    style: String,
}

impl HrStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        HrStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::THEMATIC_BREAK])
                .for_language(Lang::JA),
            style: "---".to_string(),
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = s.to_string();
        }
        rule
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

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::THEMATIC_BREAK {
            return;
        }

        let text = node.text().trim();
        if self.style != "consistent" && text != self.style {
            ctx.report(
                node.span(),
                format!(
                    "Horizontal rule style '{}' expected, got '{}'",
                    self.style, text
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn dash_hr_passes_dash_style() {
        let source = "---\n";
        let rule = HrStyle::from_options(&serde_json::json!({ "style": "---" }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn asterisk_hr_flagged_under_dash_style() {
        let source = "***\n";
        let rule = HrStyle::from_options(&serde_json::json!({ "style": "---" }));
        let diags = diagnose(&rule, source);
        assert_eq!(diags.len(), 1);
    }
}
