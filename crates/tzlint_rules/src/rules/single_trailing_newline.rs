//! `single-trailing-newline` (MD047) — flag files that do not end with a single newline character.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "single-trailing-newline";

/// Flags files that do not end with exactly one trailing newline character.
pub struct SingleTrailingNewline {
    meta: RuleMeta,
}

impl SingleTrailingNewline {
    /// Construct the rule.
    pub fn new() -> Self {
        SingleTrailingNewline {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for SingleTrailingNewline {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for SingleTrailingNewline {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        if text.is_empty() {
            return;
        }

        let len = text.len() as u32;
        if !text.ends_with('\n') {
            cx.report(
                Span::new(len.saturating_sub(1), len),
                "File should end with a newline character.",
            );
        } else if text.ends_with("\n\n") || text.ends_with("\r\n\r\n") {
            cx.report(
                Span::new(len.saturating_sub(2), len),
                "File should end with a single newline character.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn single_newline_passes() {
        let input = "Line 1\nLine 2\n";
        assert!(diagnose(&SingleTrailingNewline::new(), input).is_empty());
    }

    #[test]
    fn missing_newline_flagged() {
        let input = "Line 1\nLine 2";
        let diags = diagnose(&SingleTrailingNewline::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn multiple_newlines_flagged() {
        let input = "Line 1\nLine 2\n\n";
        let diags = diagnose(&SingleTrailingNewline::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
