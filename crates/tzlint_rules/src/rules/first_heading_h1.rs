//! `first-heading-h1` (MD002) — flag files whose first heading is not a top-level (H1) heading.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{heading_level, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "first-heading-h1";

/// Flags documents whose first heading is not a level-1 heading.
pub struct FirstHeadingH1 {
    meta: RuleMeta,
}

impl FirstHeadingH1 {
    /// Construct the rule.
    pub fn new() -> Self {
        FirstHeadingH1 {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).default_off(),
        }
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

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let first = nodes_of_kind_cx(root, NodeKind::HEADING, cx).next();
        if let Some(heading) = first
            && let Some(level) = heading_level(heading.text())
            && level != 1
        {
            cx.report(
                heading.span(),
                format!("First heading should be a top level (H1) heading; found H{level}."),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn first_heading_h1_passes() {
        let input = "# Title\n\n## Section\n";
        assert!(diagnose(&FirstHeadingH1::new(), input).is_empty());
    }

    #[test]
    fn first_heading_h2_flagged() {
        let input = "## Section\n\n# Title\n";
        let diags = diagnose(&FirstHeadingH1::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("H1"));
    }

    #[test]
    fn multiline_setext_h2_is_first_heading() {
        let input = "Alpha\nBeta\n---\n";
        assert_eq!(diagnose(&FirstHeadingH1::new(), input).len(), 1);
    }

    #[test]
    fn no_headings_passes() {
        assert!(diagnose(&FirstHeadingH1::new(), "plain text\n").is_empty());
    }
}
