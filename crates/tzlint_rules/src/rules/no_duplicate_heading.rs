//! `no-duplicate-heading` (MD024) — flag duplicate heading content.

use std::collections::HashSet;
use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-duplicate-heading";

/// Flags headings with identical content.
pub struct NoDuplicateHeading {
    meta: RuleMeta,
    siblings_only: bool,
}

impl NoDuplicateHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoDuplicateHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
            siblings_only: false,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(siblings) = options.get("siblings_only").and_then(|v| v.as_bool()) {
            rule.siblings_only = siblings;
        }
        rule
    }
}

impl Default for NoDuplicateHeading {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoDuplicateHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let mut seen = HashSet::new();
        for child in node.children() {
            if child.kind() == NodeKind::HEADING {
                let text = child.text().trim();
                // Extract inner heading text ignoring leading '#'
                let inner = text.trim_start_matches('#').trim().to_lowercase();
                if !seen.insert(inner) {
                    ctx.report(child.span(), "Multiple headings with the same content");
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
    fn unique_headings_pass() {
        let source = "# Section 1\n\n## Section 2\n";
        assert!(diagnose(&NoDuplicateHeading::new(), source).is_empty());
    }

    #[test]
    fn duplicate_heading_flagged() {
        let source = "# Section 1\n\n## Section 1\n";
        let diags = diagnose(&NoDuplicateHeading::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
