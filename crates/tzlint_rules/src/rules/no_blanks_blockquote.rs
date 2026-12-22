//! `no-blanks-blockquote` (MD028) — flag blank lines inside blockquotes.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-blanks-blockquote";

/// Flags empty lines separating blockquotes without '>' symbol.
pub struct NoBlanksBlockquote {
    meta: RuleMeta,
}

impl NoBlanksBlockquote {
    /// Construct the rule.
    pub fn new() -> Self {
        NoBlanksBlockquote {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for NoBlanksBlockquote {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoBlanksBlockquote {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let children: Vec<_> = node.children().collect();
        for i in 0..children.len().saturating_sub(1) {
            let prev = children[i];
            let child = children[i + 1];
            if prev.kind() == NodeKind::BLOCKQUOTE && child.kind() == NodeKind::BLOCKQUOTE {
                let between = ctx
                    .ast()
                    .text_of(tzlint_ast::Span::new(prev.span().end, child.span().start))
                    .unwrap_or("");
                if between.contains("\n\n") || between.trim().is_empty() {
                    ctx.report(child.span(), "Blank line inside blockquote");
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
    fn continuous_blockquote_passes() {
        let source = "> Quote 1\n>\n> Quote 2\n";
        assert!(diagnose(&NoBlanksBlockquote::new(), source).is_empty());
    }

    #[test]
    fn blank_separated_blockquote_flagged() {
        let source = "> Quote 1\n\n> Quote 2\n";
        let diags = diagnose(&NoBlanksBlockquote::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
