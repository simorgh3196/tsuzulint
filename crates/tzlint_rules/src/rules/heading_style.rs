//! `heading-style` (MD003) — flag inconsistent heading styles (atx / atx_closed / setext).

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{heading_level, heading_style, nodes_of_kind};

/// The rule id.
pub const ID: &str = "heading-style";

/// Flags headings whose style does not match the configured (or first) heading style.
pub struct HeadingStyle {
    meta: RuleMeta,
    style: String,
}

impl HeadingStyle {
    /// Construct the rule with default options (`style: "consistent"`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options.
    pub fn from_options(options: &Value) -> Self {
        let style = options
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("consistent")
            .to_string();
        HeadingStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
            style,
        }
    }
}

impl Default for HeadingStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HeadingStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut style = self.style.clone();
        for heading in nodes_of_kind(root, NodeKind::HEADING) {
            let text = heading.text();
            let Some(actual) = heading_style(text) else {
                continue;
            };
            if style == "consistent" {
                style = actual.to_string();
            }
            let level = heading_level(text).unwrap_or(0);
            let h12 = level <= 2;
            let setext_with_atx = style == "setext_with_atx"
                && ((h12 && actual == "setext") || (!h12 && actual == "atx"));
            let setext_with_atx_closed = style == "setext_with_atx_closed"
                && ((h12 && actual == "setext") || (!h12 && actual == "atx_closed"));
            if actual != style.as_str() && !setext_with_atx && !setext_with_atx_closed {
                let expected = if style == "setext_with_atx" {
                    if h12 { "setext" } else { "atx" }
                } else if style == "setext_with_atx_closed" {
                    if h12 { "setext" } else { "atx_closed" }
                } else {
                    style.as_str()
                };
                cx.report(
                    heading.span(),
                    format!("Expected: {expected}; Actual: {actual}"),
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
    fn consistent_styles_pass() {
        let input = "# H1\n\n## H2\n\n### H3\n";
        assert!(diagnose(&HeadingStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_styles_flagged() {
        let input = "# H1\n\n## Closed ##\n";
        let diags = diagnose(&HeadingStyle::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("atx_closed"));
    }

    #[test]
    fn explicit_style_flags_differing() {
        let rule = HeadingStyle::from_options(&serde_json::json!({ "style": "atx" }));
        let input = "Setext H1\n=========\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn setext_with_atx_allows_h3_atx() {
        let rule = HeadingStyle::from_options(&serde_json::json!({ "style": "setext_with_atx" }));
        let input = "Setext H1\n=========\n\nSetext H2\n---------\n\n### ATX H3\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
