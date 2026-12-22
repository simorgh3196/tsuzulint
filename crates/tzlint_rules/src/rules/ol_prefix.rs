//! `ol-prefix` (MD029) — flag ordered list prefix style mismatch.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "ol-prefix";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OlStyle {
    One,
    Ordered,
    Zero,
}

/// Flags ordered list items that do not follow the configured prefix style.
pub struct OlPrefix {
    meta: RuleMeta,
    style: OlStyle,
}

impl OlPrefix {
    /// Construct the rule.
    pub fn new() -> Self {
        OlPrefix {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::LIST]).for_language(Lang::JA),
            style: OlStyle::One,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "ordered" => OlStyle::Ordered,
                "zero" => OlStyle::Zero,
                _ => OlStyle::One,
            };
        }
        rule
    }
}

impl Default for OlPrefix {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for OlPrefix {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::LIST {
            return;
        }

        let mut index = 1;
        for child in node.children() {
            if child.kind() == NodeKind::LIST_ITEM {
                let text = child.text().trim();
                let num_str: String = text.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(num) = num_str.parse::<u32>() {
                    match self.style {
                        OlStyle::One if num != 1 => {
                            ctx.report(child.span(), "Ordered list item prefix should be 1.");
                        }
                        OlStyle::Zero if num != 0 => {
                            ctx.report(child.span(), "Ordered list item prefix should be 0.");
                        }
                        OlStyle::Ordered if num != index => {
                            ctx.report(
                                child.span(),
                                format!("Ordered list item prefix should be {}.", index),
                            );
                        }
                        _ => {}
                    }
                }
                index += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn one_style_passes() {
        let source = "1. Item 1\n1. Item 2\n";
        assert!(diagnose(&OlPrefix::new(), source).is_empty());
    }

    #[test]
    fn ordered_style_flagged_under_one_style() {
        let source = "1. Item 1\n2. Item 2\n";
        let diags = diagnose(&OlPrefix::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
