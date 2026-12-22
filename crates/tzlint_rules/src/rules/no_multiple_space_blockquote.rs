//! `no-multiple-space-blockquote` (MD027) — flag multiple spaces after blockquote symbol '>'.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-multiple-space-blockquote";

/// Flags blockquotes with multiple spaces after '>'.
pub struct NoMultipleSpaceBlockquote {
    meta: RuleMeta,
}

impl NoMultipleSpaceBlockquote {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMultipleSpaceBlockquote {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::BLOCKQUOTE])
                .for_language(Lang::JA),
        }
    }
}

impl Default for NoMultipleSpaceBlockquote {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoMultipleSpaceBlockquote {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::BLOCKQUOTE {
            return;
        }

        let text = node.text();
        for line in text.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix('>')
                && rest.starts_with("  ")
            {
                ctx.report(node.span(), "Multiple spaces after blockquote symbol");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn single_space_blockquote_passes() {
        let source = "> Quote text\n";
        assert!(diagnose(&NoMultipleSpaceBlockquote::new(), source).is_empty());
    }

    #[test]
    fn multiple_spaces_blockquote_flagged() {
        let source = ">  Quote text\n";
        let diags = diagnose(&NoMultipleSpaceBlockquote::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
