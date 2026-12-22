//! `emphasis-style` (MD049) — flag inconsistent emphasis markers (* vs _).

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "emphasis-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmphasisKind {
    Consistent,
    Asterisk,
    Underscore,
}

/// Flags emphasis markers that do not match the specified style.
pub struct EmphasisStyle {
    meta: RuleMeta,
    style: EmphasisKind,
}

impl EmphasisStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        EmphasisStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::EMPHASIS])
                .for_language(Lang::JA),
            style: EmphasisKind::Asterisk,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "asterisk" => EmphasisKind::Asterisk,
                "underscore" => EmphasisKind::Underscore,
                _ => EmphasisKind::Consistent,
            };
        }
        rule
    }
}

impl Default for EmphasisStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for EmphasisStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::EMPHASIS {
            return;
        }

        let text = node.text();
        let starts_with_star = text.starts_with('*');
        let starts_with_score = text.starts_with('_');

        match self.style {
            EmphasisKind::Asterisk if starts_with_score => {
                ctx.report(node.span(), "Emphasis style should use asterisk '*'");
            }
            EmphasisKind::Underscore if starts_with_star => {
                ctx.report(node.span(), "Emphasis style should use underscore '_'");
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
    fn asterisk_emphasis_passes_asterisk_style() {
        let source = "*emphasis*\n";
        assert!(diagnose(&EmphasisStyle::new(), source).is_empty());
    }

    #[test]
    fn underscore_emphasis_flagged_under_asterisk_style() {
        let source = "_emphasis_\n";
        let diags = diagnose(&EmphasisStyle::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
