//! `no-empty-links` (MD042) — flag empty links.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-empty-links";

/// Flags empty links with no URL or empty fragment.
pub struct NoEmptyLinks {
    meta: RuleMeta,
}

impl NoEmptyLinks {
    /// Construct the rule.
    pub fn new() -> Self {
        NoEmptyLinks {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LINK]).for_language(Lang::JA),
        }
    }
}

impl Default for NoEmptyLinks {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoEmptyLinks {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::LINK {
            return;
        }

        let text = node.text();
        if let Some(pos) = text.find("](") {
            let url = text[pos + 2..].trim_end_matches(')').trim();
            if url.is_empty() || url == "#" {
                ctx.report(node.span(), "Empty link URL");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_link_passes() {
        let source = "[text](https://example.com)\n";
        assert!(diagnose(&NoEmptyLinks::new(), source).is_empty());
    }

    #[test]
    fn empty_link_flagged() {
        let source = "[text]()\n";
        let diags = diagnose(&NoEmptyLinks::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
