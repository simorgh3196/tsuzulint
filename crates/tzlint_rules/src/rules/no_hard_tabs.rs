//! `no-hard-tabs` (MD010) — flag hard tab characters in document text.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-hard-tabs";

/// Flags hard tabs `\t` in the document.
pub struct NoHardTabs {
    meta: RuleMeta,
}

impl NoHardTabs {
    /// Construct the rule.
    pub fn new() -> Self {
        NoHardTabs {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for NoHardTabs {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoHardTabs {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        for (i, b) in text.bytes().enumerate() {
            if b == b'\t' {
                let start = i as u32;
                cx.report(
                    Span::new(start, start + 1),
                    "Hard tab character found; use spaces for indentation instead.",
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn clean_spaces_pass() {
        let input = "    code block\n  item\n";
        assert!(diagnose(&NoHardTabs::new(), input).is_empty());
    }

    #[test]
    fn hard_tabs_flagged() {
        let input = "\tcode block\n\titem\n";
        let diags = diagnose(&NoHardTabs::new(), input);
        assert_eq!(diags.len(), 2);
    }
}
