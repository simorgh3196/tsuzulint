//! `single-h1` (MD025) — flag multiple top-level headings (H1) in a document.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::heading_level;

/// The rule id.
pub const ID: &str = "single-h1";

/// Flags multiple top-level (H1) headings in the document.
pub struct SingleH1 {
    meta: RuleMeta,
}

impl SingleH1 {
    /// Construct the rule.
    pub fn new() -> Self {
        SingleH1 {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }

    fn is_h1(text: &str) -> bool {
        // ATX (including the empty `#`) and setext H1s both count.
        heading_level(text) == Some(1)
    }
}

impl Default for SingleH1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for SingleH1 {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut h1_count = 0;
        let mut visited = vec![false; cx.ast().len()];
        if let Some(slot) = visited.get_mut(root.id().0 as usize) {
            *slot = true;
        }
        let mut stack = vec![root];

        while let Some(node) = stack.pop() {
            if node.kind() == NodeKind::HEADING && Self::is_h1(node.text()) {
                h1_count += 1;
                if h1_count > 1 {
                    cx.report(
                        node.span(),
                        "Multiple top-level headings (H1) found in document.",
                    );
                }
            }

            let children: Vec<_> = node.children().collect();
            for child in children.into_iter().rev() {
                if let Some(slot) = visited.get_mut(child.id().0 as usize)
                    && !*slot
                {
                    *slot = true;
                    stack.push(child);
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
    fn single_h1_passes() {
        let input = "# Title\n\n## Section 1\n\n## Section 2\n";
        assert!(diagnose(&SingleH1::new(), input).is_empty());
    }

    #[test]
    fn setext_and_empty_atx_h1_count() {
        assert_eq!(
            diagnose(&SingleH1::new(), "# First\n\nSecond\n======\n").len(),
            1
        );
        assert_eq!(diagnose(&SingleH1::new(), "#\n\n# Second\n").len(), 1);
        assert_eq!(
            diagnose(&SingleH1::new(), "# First\n\nAlpha\nBeta\n======\n").len(),
            1
        );
    }

    #[test]
    fn multiple_h1_flagged() {
        let input = "# Title 1\n\n# Title 2\n";
        let diags = diagnose(&SingleH1::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
