//! `blanks-around-fences` (MD031) — flag fenced code blocks without surrounding blank lines.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "blanks-around-fences";

/// Flags fenced code blocks missing blank lines before or after.
pub struct BlanksAroundFences {
    meta: RuleMeta,
}

impl BlanksAroundFences {
    /// Construct the rule.
    pub fn new() -> Self {
        BlanksAroundFences {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for BlanksAroundFences {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for BlanksAroundFences {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let children: Vec<_> = node.children().collect();
        for (i, child) in children.iter().enumerate() {
            if child.kind() == NodeKind::CODE {
                // Check preceding node
                if i > 0 {
                    let prev = children[i - 1];
                    let between = ctx
                        .ast()
                        .text_of(tzlint_ast::Span::new(prev.span().end, child.span().start))
                        .unwrap_or("");
                    if between.chars().filter(|c| *c == '\n').count() < 2 {
                        ctx.report(
                            child.span(),
                            "Fenced code block should be preceded by a blank line",
                        );
                    }
                }

                // Check following node
                if i + 1 < children.len() {
                    let next = children[i + 1];
                    let between = ctx
                        .ast()
                        .text_of(tzlint_ast::Span::new(child.span().end, next.span().start))
                        .unwrap_or("");
                    if between.chars().filter(|c| *c == '\n').count() < 2 {
                        ctx.report(
                            child.span(),
                            "Fenced code block should be followed by a blank line",
                        );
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
    fn fenced_code_with_blanks_passes() {
        let source = "Paragraph\n\n```js\nconst a = 1;\n```\n\nParagraph\n";
        assert!(diagnose(&BlanksAroundFences::new(), source).is_empty());
    }

    #[test]
    fn fenced_code_without_blanks_flagged() {
        let source = "Paragraph\n```js\nconst a = 1;\n```\nParagraph\n";
        let diags = diagnose(&BlanksAroundFences::new(), source);
        assert_eq!(diags.len(), 2);
    }
}
