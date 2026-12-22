//! `heading-start-left` (MD023) — flag headings that do not start at the left margin.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "heading-start-left";

/// Flags headings preceded by leading whitespace.
pub struct HeadingStartLeft {
    meta: RuleMeta,
}

impl HeadingStartLeft {
    /// Construct the rule.
    pub fn new() -> Self {
        HeadingStartLeft {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::HEADING])
                .for_language(Lang::JA),
        }
    }
}

impl Default for HeadingStartLeft {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HeadingStartLeft {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::HEADING {
            return;
        }

        let span = node.span();
        let text = node.text();
        let first_line = text.lines().next().unwrap_or(text);
        if first_line.starts_with(' ') || first_line.starts_with('\t') {
            ctx.report(span, "Heading should start at the left margin");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn left_aligned_heading_passes() {
        let source = "# Heading\n";
        assert!(diagnose(&HeadingStartLeft::new(), source).is_empty());
    }

    #[test]
    fn indented_heading_flagged() {
        let source = "  # Heading\n";
        let diags = diagnose(&HeadingStartLeft::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
