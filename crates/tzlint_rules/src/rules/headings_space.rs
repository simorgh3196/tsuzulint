//! `headings-space` (MD022) — flag headings missing blank lines around them.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "headings-space";

/// Flags headings that are not surrounded by blank lines.
pub struct HeadingsSpace {
    meta: RuleMeta,
}

impl HeadingsSpace {
    /// Construct the rule.
    pub fn new() -> Self {
        HeadingsSpace {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for HeadingsSpace {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HeadingsSpace {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let children: Vec<_> = node.children().collect();
        for (i, child) in children.iter().enumerate() {
            if child.kind() == NodeKind::HEADING {
                // Check line above (if not first element)
                if i > 0 {
                    let prev = children[i - 1];
                    let between = ctx
                        .ast()
                        .text_of(tzlint_ast::Span::new(prev.span().end, child.span().start))
                        .unwrap_or("");
                    if between.chars().filter(|c| *c == '\n').count() < 2 {
                        ctx.report(child.span(), "Heading should be preceded by a blank line");
                    }
                }

                // Check line below (if not last element)
                if i + 1 < children.len() {
                    let next = children[i + 1];
                    let between = ctx
                        .ast()
                        .text_of(tzlint_ast::Span::new(child.span().end, next.span().start))
                        .unwrap_or("");
                    if between.chars().filter(|c| *c == '\n').count() < 2 {
                        ctx.report(child.span(), "Heading should be followed by a blank line");
                    }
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
    fn heading_with_surrounding_blank_lines_passes() {
        let source = "Paragraph 1\n\n# Heading\n\nParagraph 2\n";
        assert!(diagnose(&HeadingsSpace::new(), source).is_empty());
    }

    #[test]
    fn heading_without_surrounding_blank_lines_flagged() {
        let source = "Paragraph 1\n# Heading\nParagraph 2\n";
        let diags = diagnose(&HeadingsSpace::new(), source);
        assert_eq!(diags.len(), 2);
    }
}
