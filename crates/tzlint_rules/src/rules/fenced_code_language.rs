//! `fenced-code-language` (MD040) — flag fenced code blocks without a specified language.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "fenced-code-language";

/// Flags fenced code blocks without language specification.
pub struct FencedCodeLanguage {
    meta: RuleMeta,
}

impl FencedCodeLanguage {
    /// Construct the rule.
    pub fn new() -> Self {
        FencedCodeLanguage {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::CODE]),
        }
    }
}

impl Default for FencedCodeLanguage {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for FencedCodeLanguage {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = node.text();
        let trimmed = text.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let Some(&fence_char) = trimmed.as_bytes().first() else {
                return;
            };
            let fence_len = trimmed.bytes().take_while(|&b| b == fence_char).count();
            let first_line = trimmed
                .get(fence_len..)
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
                .trim();
            if first_line.is_empty() {
                cx.report(
                    node.span(),
                    "Fenced code block should have a language specified.",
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
    fn specified_language_passes() {
        let input = "```rust\nfn main() {}\n```\n";
        assert!(diagnose(&FencedCodeLanguage::new(), input).is_empty());
    }

    #[test]
    fn missing_language_flagged() {
        let input = "```\nsome code\n```\n";
        let diags = diagnose(&FencedCodeLanguage::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
