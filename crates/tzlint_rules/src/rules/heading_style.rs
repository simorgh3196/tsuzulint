//! `heading-style` (MD003) — flag heading style inconsistencies.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "heading-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Consistent,
    Atx,
    AtxClosed,
    Setext,
    SetextWithAtx,
}

/// Flags headings that do not conform to the specified style.
pub struct HeadingStyle {
    meta: RuleMeta,
    style: Style,
}

impl HeadingStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        HeadingStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::HEADING])
                .for_language(Lang::JA),
            style: Style::Consistent,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "atx" => Style::Atx,
                "atx_closed" => Style::AtxClosed,
                "setext" => Style::Setext,
                "setext_with_atx" => Style::SetextWithAtx,
                _ => Style::Consistent,
            };
        }
        rule
    }
}

impl Default for HeadingStyle {
    fn default() -> Self {
        Self::new()
    }
}

fn detect_heading_style(line: &str) -> Option<Style> {
    let trimmed = line.trim();
    if trimmed.starts_with('#') {
        if trimmed.ends_with('#') && trimmed.len() > 1 && !trimmed.ends_with("\\#") {
            Some(Style::AtxClosed)
        } else {
            Some(Style::Atx)
        }
    } else {
        None
    }
}

impl Rule for HeadingStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::HEADING {
            return;
        }

        let span = node.span();
        let text = node.text();
        let line = text.lines().next().unwrap_or(text);

        let detected = detect_heading_style(line);
        if let Some(detected_style) = detected {
            match self.style {
                Style::Atx if detected_style != Style::Atx => {
                    ctx.report(span, "Expected ATX style heading");
                }
                Style::AtxClosed if detected_style != Style::AtxClosed => {
                    ctx.report(span, "Expected ATX closed style heading");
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
    fn atx_heading_passes_atx_style() {
        let source = "# Heading\n";
        let rule = HeadingStyle::from_options(&serde_json::json!({ "style": "atx" }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn atx_closed_flagged_under_atx() {
        let source = "# Heading #\n";
        let rule = HeadingStyle::from_options(&serde_json::json!({ "style": "atx" }));
        let diags = diagnose(&rule, source);
        assert_eq!(diags.len(), 1);
    }
}
