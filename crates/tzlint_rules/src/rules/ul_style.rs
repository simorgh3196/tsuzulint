//! `ul-style` (MD004) — flag unordered list style inconsistency.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "ul-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UlStyleKind {
    Consistent,
    Asterisk,
    Dash,
    Plus,
}

/// Flags unordered list items that do not use the specified marker.
pub struct UlStyle {
    meta: RuleMeta,
    style: UlStyleKind,
}

impl UlStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        UlStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST_ITEM])
                .for_language(Lang::JA),
            style: UlStyleKind::Consistent,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "asterisk" => UlStyleKind::Asterisk,
                "dash" => UlStyleKind::Dash,
                "plus" => UlStyleKind::Plus,
                _ => UlStyleKind::Consistent,
            };
        }
        rule
    }
}

impl Default for UlStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for UlStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::LIST_ITEM {
            return;
        }

        let text = node.text().trim();
        if let Some(first_char) = text.chars().next() {
            match self.style {
                UlStyleKind::Dash
                    if first_char != '-' && (first_char == '*' || first_char == '+') =>
                {
                    ctx.report(node.span(), "Unordered list item should use dash '-'");
                }
                UlStyleKind::Asterisk
                    if first_char != '*' && (first_char == '-' || first_char == '+') =>
                {
                    ctx.report(node.span(), "Unordered list item should use asterisk '*'");
                }
                UlStyleKind::Plus
                    if first_char != '+' && (first_char == '-' || first_char == '*') =>
                {
                    ctx.report(node.span(), "Unordered list item should use plus '+'");
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn dash_item_passes_dash_style() {
        let source = "- Item 1\n";
        let rule = UlStyle::from_options(&serde_json::json!({ "style": "dash" }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn asterisk_item_flagged_under_dash_style() {
        let source = "* Item 1\n";
        let rule = UlStyle::from_options(&serde_json::json!({ "style": "dash" }));
        let diags = diagnose(&rule, source);
        assert_eq!(diags.len(), 1);
    }
}
