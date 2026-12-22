//! `strong-style` (MD050) — flag inconsistent strong emphasis markers (** vs __).

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "strong-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrongKind {
    Consistent,
    Asterisk,
    Underscore,
}

/// Flags strong emphasis markers that do not match the specified style.
pub struct StrongStyle {
    meta: RuleMeta,
    style: StrongKind,
}

impl StrongStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        StrongStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::STRONG])
                .for_language(Lang::JA),
            style: StrongKind::Asterisk,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "asterisk" => StrongKind::Asterisk,
                "underscore" => StrongKind::Underscore,
                _ => StrongKind::Consistent,
            };
        }
        rule
    }
}

impl Default for StrongStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for StrongStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::STRONG {
            return;
        }

        let text = node.text();
        let starts_with_star = text.starts_with("**");
        let starts_with_score = text.starts_with("__");

        match self.style {
            StrongKind::Asterisk if starts_with_score => {
                ctx.report(
                    node.span(),
                    "Strong emphasis style should use asterisk '**'",
                );
            }
            StrongKind::Underscore if starts_with_star => {
                ctx.report(
                    node.span(),
                    "Strong emphasis style should use underscore '__'",
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn asterisk_strong_passes_asterisk_style() {
        let source = "**strong**\n";
        assert!(diagnose(&StrongStyle::new(), source).is_empty());
    }

    #[test]
    fn underscore_strong_flagged_under_asterisk_style() {
        let source = "__strong__\n";
        let diags = diagnose(&StrongStyle::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
