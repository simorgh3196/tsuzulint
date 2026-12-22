//! `list-marker-space` (MD030) — flag spaces after list markers.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "list-marker-space";

/// Flags list items with incorrect spaces after the marker.
pub struct ListMarkerSpace {
    meta: RuleMeta,
    ul_single: usize,
    ol_single: usize,
}

impl ListMarkerSpace {
    /// Construct the rule.
    pub fn new() -> Self {
        ListMarkerSpace {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST_ITEM])
                .for_language(Lang::JA),
            ul_single: 1,
            ol_single: 1,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(ul) = options.get("ul_single").and_then(|v| v.as_u64()) {
            rule.ul_single = ul as usize;
        }
        if let Some(ol) = options.get("ol_single").and_then(|v| v.as_u64()) {
            rule.ol_single = ol as usize;
        }
        rule
    }
}

impl Default for ListMarkerSpace {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for ListMarkerSpace {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::LIST_ITEM {
            return;
        }

        let text = node.text().trim_start();
        if let Some(pos) = text.find([' ', '\t']) {
            let marker = &text[..pos];
            let after_marker = &text[pos..];
            let spaces = after_marker.chars().take_while(|c| *c == ' ').count();

            let expected = if marker.ends_with('.') || marker.ends_with(')') {
                self.ol_single
            } else {
                self.ul_single
            };

            if spaces != expected {
                ctx.report(
                    node.span(),
                    format!(
                        "Expected {} space(s) after list marker, got {}",
                        expected, spaces
                    ),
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
    fn single_space_after_marker_passes() {
        let source = "- Item 1\n";
        assert!(diagnose(&ListMarkerSpace::new(), source).is_empty());
    }

    #[test]
    fn multiple_spaces_after_marker_flagged() {
        let source = "-   Item 1\n";
        let diags = diagnose(&ListMarkerSpace::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
