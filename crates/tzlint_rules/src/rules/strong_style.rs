//! `strong-style` (MD050) — flag inconsistent strong delimiters (`**` vs `__`).
//!
//! Mirrors markdownlint: `style` is `consistent` (default, set by the first strong), `asterisk`
//! or `underscore`. Both the opening and the closing marker are reported. The underscore style
//! skips intraword strong (a word char hugging either marker) — the same exception markdownlint
//! applies.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind_cx;

/// The rule id.
pub const ID: &str = "strong-style";

/// Flags strong emphasis whose delimiter does not match the configured (or first) style.
pub struct StrongStyle {
    meta: RuleMeta,
    style: String,
}

impl StrongStyle {
    /// Construct the rule with default options (`style: \"consistent\"`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`style`).
    pub fn from_options(options: &Value) -> Self {
        let style = options
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("consistent")
            .to_string();
        StrongStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            style,
        }
    }
}

impl Default for StrongStyle {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `c` is a word character (markdownlint's `\w`).
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl Rule for StrongStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let mut style = self.style.clone();
        for node in nodes_of_kind_cx(root, NodeKind::STRONG, cx) {
            let node_text = node.text();
            let first = node_text.chars().next().unwrap_or('*');
            let actual = if first == '*' {
                "asterisk"
            } else {
                "underscore"
            };
            if style == "consistent" {
                style = actual.to_string();
            }
            if style == actual {
                continue;
            }
            let (start, end) = (node.span().start as usize, node.span().end as usize);
            let before = text.get(..start).and_then(|s| s.chars().last());
            let after = text.get(end..).and_then(|s| s.chars().next());
            let intraword = style == "underscore"
                && (before.is_some_and(is_word_char) || after.is_some_and(is_word_char));
            if intraword {
                continue;
            }
            let message = format!("Expected: {style}; Actual: {actual}");
            cx.report(
                tzlint_ast::Span::new(start as u32, start.saturating_add(2) as u32),
                message.clone(),
            );
            cx.report(
                tzlint_ast::Span::new(end.saturating_sub(2) as u32, end as u32),
                message,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn consistent_asterisk_passes() {
        let input = "**strong** and **strong2**\n";
        assert!(diagnose(&StrongStyle::new(), input).is_empty());
    }

    #[test]
    fn consistent_underscore_passes() {
        let input = "__strong__ and __strong2__\n";
        assert!(diagnose(&StrongStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_markers_flagged_twice() {
        let input = "**strong** and __strong2__\n";
        let diags = diagnose(&StrongStyle::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn cjk_adjacency_is_not_intraword() {
        let rule = StrongStyle::from_options(&serde_json::json!({ "style": "underscore" }));
        assert_eq!(diagnose(&rule, "**文**字\n").len(), 2);
    }

    #[test]
    fn explicit_asterisk_flags_underscores() {
        let rule = StrongStyle::from_options(&serde_json::json!({ "style": "asterisk" }));
        let input = "__strong__\n";
        assert_eq!(diagnose(&rule, input).len(), 2);
    }
}
