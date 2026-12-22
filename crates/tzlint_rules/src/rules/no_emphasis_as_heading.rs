//! `no-emphasis-as-heading` (MD036) — flag paragraphs that use emphasis instead of a heading.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-emphasis-as-heading";

/// Flags paragraphs formatted solely with emphasis or strong emphasis.
pub struct NoEmphasisAsHeading {
    meta: RuleMeta,
}

impl NoEmphasisAsHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoEmphasisAsHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::PARAGRAPH])
                .for_language(Lang::JA),
        }
    }
}

impl Default for NoEmphasisAsHeading {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoEmphasisAsHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::PARAGRAPH {
            return;
        }

        let children: Vec<_> = node.children().collect();
        if children.len() == 1 {
            let child_kind = children[0].kind();
            if child_kind == NodeKind::STRONG || child_kind == NodeKind::EMPHASIS {
                ctx.report(node.span(), "Emphasis used instead of a heading");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn normal_paragraph_passes() {
        let source = "Normal text\n";
        assert!(diagnose(&NoEmphasisAsHeading::new(), source).is_empty());
    }

    #[test]
    fn emphasis_as_heading_flagged() {
        let source = "**Heading Text**\n";
        let diags = diagnose(&NoEmphasisAsHeading::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
