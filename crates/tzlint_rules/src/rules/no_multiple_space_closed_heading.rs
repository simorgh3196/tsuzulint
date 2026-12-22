//! `no-multiple-space-closed-heading` (MD021) — flag multiple spaces in closed ATX style headings.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-multiple-space-closed-heading";

/// Flags multiple spaces inside closed ATX headings (e.g. `#  Heading  #`).
pub struct NoMultipleSpaceClosedHeading {
    meta: RuleMeta,
}

impl NoMultipleSpaceClosedHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMultipleSpaceClosedHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::HEADING])
                .for_language(Lang::JA),
        }
    }
}

impl Default for NoMultipleSpaceClosedHeading {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoMultipleSpaceClosedHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::HEADING {
            return;
        }

        let span = node.span();
        let text = node.text();
        let line = text.lines().next().unwrap_or(text).trim();

        if line.starts_with('#') && line.ends_with('#') && line.len() > 1 {
            let hashes_start = line.chars().take_while(|c| *c == '#').count();
            let rest = &line[hashes_start..];
            let inner = rest.trim_end_matches('#');

            if inner.starts_with("  ") || inner.ends_with("  ") {
                ctx.report(span, "Multiple spaces inside closed ATX heading");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_closed_heading_passes() {
        let source = "# Heading #\n";
        assert!(diagnose(&NoMultipleSpaceClosedHeading::new(), source).is_empty());
    }

    #[test]
    fn multiple_space_closed_heading_flagged() {
        let source = "#  Heading  #\n";
        let diags = diagnose(&NoMultipleSpaceClosedHeading::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
