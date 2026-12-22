//! `required-headings` (MD043) — flag missing required headings.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "required-headings";

/// Flags documents missing required headings structure.
pub struct RequiredHeadings {
    meta: RuleMeta,
    required: Vec<String>,
}

impl RequiredHeadings {
    /// Construct the rule.
    pub fn new() -> Self {
        RequiredHeadings {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
            required: Vec::new(),
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(arr) = options.get("headings").and_then(|v| v.as_array()) {
            rule.required = arr
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
        }
        rule
    }
}

impl Default for RequiredHeadings {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for RequiredHeadings {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT || self.required.is_empty() {
            return;
        }

        let headings: Vec<String> = node
            .children()
            .filter(|c| c.kind() == NodeKind::HEADING)
            .map(|c| c.text().trim().to_string())
            .collect();

        for req in &self.required {
            if req == "*" {
                continue;
            }
            if !headings.iter().any(|h| h == req || h.ends_with(req)) {
                ctx.report(
                    node.span(),
                    format!("Required heading '{}' is missing", req),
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
    fn required_headings_present_pass() {
        let source = "# Title\n\n## Overview\n";
        let rule = RequiredHeadings::from_options(&serde_json::json!({
            "headings": ["# Title", "## Overview"]
        }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn missing_required_heading_flagged() {
        let source = "# Title\n";
        let rule = RequiredHeadings::from_options(&serde_json::json!({
            "headings": ["# Title", "## Overview"]
        }));
        let diags = diagnose(&rule, source);
        assert_eq!(diags.len(), 1);
    }
}
