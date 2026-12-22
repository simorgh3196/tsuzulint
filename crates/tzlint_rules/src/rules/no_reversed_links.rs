//! `no-reversed-links` (MD011) — flag reversed link syntax `(text)[url]`.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-reversed-links";

/// Flags reversed link syntax `(text)[url]`.
pub struct NoReversedLinks {
    meta: RuleMeta,
}

impl NoReversedLinks {
    /// Construct the rule.
    pub fn new() -> Self {
        NoReversedLinks {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for NoReversedLinks {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoReversedLinks {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let source = &ctx.ast().text;
        // Regex-like simple pattern check for (text)[url]
        let bytes = source.as_bytes();
        let len = bytes.len();
        let mut i = 0;

        while i < len {
            if bytes[i] == b'('
                && let Some(close_paren) = source[i..].find(')')
            {
                let end_paren = i + close_paren;
                if end_paren + 1 < len
                    && bytes[end_paren + 1] == b'['
                    && let Some(close_bracket) = source[end_paren + 1..].find(']')
                {
                    let end_bracket = end_paren + 1 + close_bracket;
                    ctx.report(
                        Span::new(i as u32, (end_bracket + 1) as u32),
                        "Reversed link syntax (text)[url] should be [text](url)",
                    );
                    i = end_bracket;
                }
            }
            i += 1;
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
        assert!(diagnose(&NoReversedLinks::new(), source).is_empty());
    }

    #[test]
    fn reversed_link_flagged() {
        let source = "(text)[https://example.com]\n";
        let diags = diagnose(&NoReversedLinks::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
