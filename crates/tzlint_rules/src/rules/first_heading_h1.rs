//! `first-heading-h1` (MD002) — flag first heading in document if it is not H1.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "first-heading-h1";

/// Flags documents where the first heading is not an H1.
pub struct FirstHeadingH1 {
    meta: RuleMeta,
    level: u32,
}

impl FirstHeadingH1 {
    /// Construct the rule.
    pub fn new() -> Self {
        FirstHeadingH1 {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
            level: 1,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(lvl) = options.get("level").and_then(|v| v.as_u64()) {
            rule.level = lvl as u32;
        }
        rule
    }
}

impl Default for FirstHeadingH1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for FirstHeadingH1 {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        for child in node.children() {
            if child.kind() == NodeKind::HEADING {
                let text = child.text().trim();
                let hash_count = text.chars().take_while(|c| *c == '#').count();
                if hash_count != 1 {
                    ctx.report(child.span(), "First heading in document should be H1");
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_first_heading_passes() {
        let source = "# Title\n\n## Section\n";
        assert!(diagnose(&FirstHeadingH1::new(), source).is_empty());
    }

    #[test]
    fn invalid_first_heading_flagged() {
        let source = "## Section 1\n\n# Title\n";
        let diags = diagnose(&FirstHeadingH1::new(), source);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "First heading in document should be H1");
    }
}
