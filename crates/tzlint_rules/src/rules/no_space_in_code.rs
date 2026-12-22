//! `no-space-in-code` (MD038) — flag spaces inside inline code spans.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-space-in-code";

/// Flags spaces inside inline code spans (e.g. `` ` code ` ``).
pub struct NoSpaceInCode {
    meta: RuleMeta,
}

impl NoSpaceInCode {
    /// Construct the rule.
    pub fn new() -> Self {
        NoSpaceInCode {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::INLINE_CODE])
                .for_language(Lang::JA),
        }
    }
}

impl Default for NoSpaceInCode {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoSpaceInCode {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::INLINE_CODE {
            return;
        }

        let text = node.text();
        let trimmed = text.trim_matches('`');
        if (trimmed.starts_with(' ') && !trimmed.starts_with(" `"))
            || (trimmed.ends_with(' ') && !trimmed.ends_with("` "))
        {
            if trimmed.trim().is_empty() {
                return;
            }
            ctx.report(node.span(), "Spaces inside inline code span");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn clean_inline_code_passes() {
        let source = "Text `code` text\n";
        assert!(diagnose(&NoSpaceInCode::new(), source).is_empty());
    }

    #[test]
    fn space_in_inline_code_flagged() {
        let source = "Text ` code ` text\n";
        let diags = diagnose(&NoSpaceInCode::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
