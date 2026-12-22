//! `no-space-in-links` (MD039) — flag spaces inside link text.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-space-in-links";

/// Flags spaces inside link text (e.g. `[ text ](url)`).
pub struct NoSpaceInLinks {
    meta: RuleMeta,
}

impl NoSpaceInLinks {
    /// Construct the rule.
    pub fn new() -> Self {
        NoSpaceInLinks {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LINK]).for_language(Lang::JA),
        }
    }
}

impl Default for NoSpaceInLinks {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoSpaceInLinks {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::LINK {
            return;
        }

        let text = node.text();
        if let (Some(start), Some(end)) = (text.find('['), text.find(']'))
            && start < end
        {
            let inner = &text[start + 1..end];
            if inner.starts_with(' ') || inner.ends_with(' ') {
                ctx.report(node.span(), "Spaces inside link text");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn clean_link_passes() {
        let source = "[link](https://example.com)\n";
        assert!(diagnose(&NoSpaceInLinks::new(), source).is_empty());
    }

    #[test]
    fn space_in_link_flagged() {
        let source = "[ link ](https://example.com)\n";
        let diags = diagnose(&NoSpaceInLinks::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
