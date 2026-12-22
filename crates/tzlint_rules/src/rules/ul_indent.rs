//! `ul-indent` (MD007) — flag unordered list item indentation.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "ul-indent";

/// Flags nested unordered list items that do not use the configured indent width.
pub struct UlIndent {
    meta: RuleMeta,
    indent: usize,
}

impl UlIndent {
    /// Construct the rule.
    pub fn new() -> Self {
        UlIndent {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST_ITEM])
                .for_language(Lang::JA),
            indent: 2,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(i) = options.get("indent").and_then(|v| v.as_u64()) {
            rule.indent = i as usize;
        }
        rule
    }
}

impl Default for UlIndent {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for UlIndent {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::LIST_ITEM {
            return;
        }

        let text = node.text();
        let first_line = text.lines().next().unwrap_or(text);
        let spaces = first_line.chars().take_while(|c| *c == ' ').count();

        if spaces > 0 && spaces % self.indent != 0 {
            ctx.report(
                node.span(),
                format!(
                    "Unordered list indentation should be a multiple of {} spaces",
                    self.indent
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_ul_indent_passes() {
        let source = "- Level 1\n  - Level 2\n";
        assert!(diagnose(&UlIndent::new(), source).is_empty());
    }

    #[test]
    fn invalid_ul_indent_flagged() {
        let source = "- Level 1\n   - Level 2\n";
        let diags = diagnose(&UlIndent::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
