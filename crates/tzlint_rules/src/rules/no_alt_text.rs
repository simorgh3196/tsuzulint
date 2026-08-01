//! `no-alt-text` (MD045) — flag images without alternate text.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-alt-text";

/// Flags images missing alternate text (e.g. `![](url)`).
pub struct NoAltText {
    meta: RuleMeta,
}

impl NoAltText {
    /// Construct the rule.
    pub fn new() -> Self {
        NoAltText {
            meta: RuleMeta::new(
                ID,
                Severity::Warning,
                vec![NodeKind::IMAGE, NodeKind::IMAGE_REFERENCE],
            )
            .for_language(Lang::JA),
        }
    }
}

impl Default for NoAltText {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoAltText {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = node.text();
        if text.starts_with("![]") {
            cx.report(node.span(), "Images should have alternate text (alt text).");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn alt_text_present_passes() {
        let input = "![An image](https://example.com/img.png)\n";
        assert!(diagnose(&NoAltText::new(), input).is_empty());
    }

    #[test]
    fn empty_alt_text_flagged() {
        let input = "![](https://example.com/img.png)\n";
        let diags = diagnose(&NoAltText::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
