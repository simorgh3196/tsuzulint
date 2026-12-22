//! `no-inline-html` (MD033) — flag raw inline HTML elements.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-inline-html";

/// Flags raw inline HTML elements except those allowed by options.
pub struct NoInlineHtml {
    meta: RuleMeta,
    allowed_elements: Vec<String>,
}

impl NoInlineHtml {
    /// Construct the rule.
    pub fn new() -> Self {
        NoInlineHtml {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::HTML]).for_language(Lang::JA),
            allowed_elements: Vec::new(),
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(arr) = options.get("allowed_elements").and_then(|v| v.as_array()) {
            rule.allowed_elements = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_lowercase()))
                .collect();
        }
        rule
    }
}

impl Default for NoInlineHtml {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoInlineHtml {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::HTML {
            return;
        }

        let text = node.text().trim();
        if let Some(rest) = text.strip_prefix('<') {
            let tag_name = rest
                .trim_start_matches('/')
                .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
                .next()
                .unwrap_or("")
                .to_lowercase();

            if !tag_name.is_empty() && !self.allowed_elements.contains(&tag_name) {
                ctx.report(
                    node.span(),
                    format!("Inline HTML element '<{}>' forbidden", tag_name),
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
    fn allowed_html_passes() {
        let source = "<div>text</div>\n";
        let rule = NoInlineHtml::from_options(&serde_json::json!({
            "allowed_elements": ["div"]
        }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn forbidden_html_flagged() {
        let source = "<span>text</span>\n";
        let diags = diagnose(&NoInlineHtml::new(), source);
        assert_eq!(diags.len(), 2);
    }
}
