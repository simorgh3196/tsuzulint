//! `blanks-around-lists` (MD032) — flag lists missing surrounding blank lines.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "blanks-around-lists";

/// Flags lists not surrounded by blank lines.
pub struct BlanksAroundLists {
    meta: RuleMeta,
}

impl BlanksAroundLists {
    /// Construct the rule.
    pub fn new() -> Self {
        BlanksAroundLists {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for BlanksAroundLists {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for BlanksAroundLists {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let children: Vec<_> = node.children().collect();
        for (i, child) in children.iter().enumerate() {
            if child.kind() == NodeKind::LIST {
                // Preceding check
                if i > 0 {
                    let prev = children[i - 1];
                    let between = ctx
                        .ast()
                        .text_of(tzlint_ast::Span::new(prev.span().end, child.span().start))
                        .unwrap_or("");
                    if !between.contains("\n\n") {
                        ctx.report(child.span(), "List should be preceded by a blank line");
                    }
                }

                // Following check
                if i + 1 < children.len() {
                    let next = children[i + 1];
                    let between = ctx
                        .ast()
                        .text_of(tzlint_ast::Span::new(child.span().end, next.span().start))
                        .unwrap_or("");
                    let child_text = child.text();
                    if !between.contains("\n\n")
                        && !child_text.ends_with("\n\n")
                        && !between.contains('\n')
                    {
                        ctx.report(child.span(), "List should be followed by a blank line");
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
    fn list_with_blanks_passes() {
        let source = "Paragraph 1\n\n- Item 1\n\nParagraph 2\n";
        assert!(diagnose(&BlanksAroundLists::new(), source).is_empty());
    }

    #[test]
    fn list_without_blanks_flagged() {
        let source = "Paragraph 1\n- Item 1\nParagraph 2\n";
        let diags = diagnose(&BlanksAroundLists::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
