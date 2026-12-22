//! `list-indent` (MD005) — flag inconsistent indentation for list items at the same level.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "list-indent";

/// Flags list items at the same level with inconsistent indentation.
pub struct ListIndent {
    meta: RuleMeta,
}

impl ListIndent {
    /// Construct the rule.
    pub fn new() -> Self {
        ListIndent {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST]).for_language(Lang::JA),
        }
    }
}

impl Default for ListIndent {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for ListIndent {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::LIST {
            return;
        }

        let mut expected_indent = None;
        for child in node.children() {
            if child.kind() == NodeKind::LIST_ITEM {
                let text = child.text();
                let first_line = text.lines().next().unwrap_or(text);
                let indent = first_line.chars().take_while(|c| c.is_whitespace()).count();

                if let Some(exp) = expected_indent {
                    if indent != exp {
                        ctx.report(
                            child.span(),
                            format!(
                                "Inconsistent list item indentation (expected {} spaces, got {})",
                                exp, indent
                            ),
                        );
                    }
                } else {
                    expected_indent = Some(indent);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn consistent_list_indent_passes() {
        let source = "- Item 1\n- Item 2\n";
        assert!(diagnose(&ListIndent::new(), source).is_empty());
    }

    #[test]
    fn inconsistent_list_indent_flagged() {
        let source = "- Item 1\n - Item 2\n";
        let diags = diagnose(&ListIndent::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
