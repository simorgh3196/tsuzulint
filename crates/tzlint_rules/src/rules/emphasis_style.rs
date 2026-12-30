//! `emphasis-style` (MD049) — flag inconsistent emphasis delimiters (`*` vs `_`).
//!
//! Mirrors markdownlint: `style` is `consistent` (default, set by the first emphasis),
//! `asterisk` or `underscore`. Both the opening and the closing marker are reported. The
//! underscore style skips intraword emphasis (a word char hugging either marker) — the same
//! exception markdownlint applies.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind_cx;

/// The rule id.
pub const ID: &str = "emphasis-style";

/// Flags emphasis whose delimiter does not match the configured (or first) style.
pub struct EmphasisStyle {
    meta: RuleMeta,
    style: String,
}

impl EmphasisStyle {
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
        EmphasisStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            style,
        }
    }
}

impl Default for EmphasisStyle {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `c` is a word character (markdownlint's `\w`).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Rule for EmphasisStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let mut style = self.style.clone();
        for node in nodes_of_kind_cx(root, NodeKind::EMPHASIS, cx) {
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
            // Underscore style does not apply to intraword emphasis: a word character
            // hugging either marker exempts the node.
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
                tzlint_ast::Span::new(start as u32, start.saturating_add(1) as u32),
                message.clone(),
            );
            cx.report(
                tzlint_ast::Span::new(end.saturating_sub(1) as u32, end as u32),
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
        let input = "*em* and *em2*\n";
        assert!(diagnose(&EmphasisStyle::new(), input).is_empty());
    }

    #[test]
    fn consistent_underscore_passes() {
        let input = "_em_ and _em2_\n";
        assert!(diagnose(&EmphasisStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_markers_flagged_twice() {
        let input = "*em* and _em2_\n";
        let diags = diagnose(&EmphasisStyle::new(), input);
        assert_eq!(diags.len(), 2); // opening + closing marker of the `_` emphasis
    }

    #[test]
    fn explicit_asterisk_flags_underscores() {
        let rule = EmphasisStyle::from_options(&serde_json::json!({ "style": "asterisk" }));
        let input = "_em_\n";
        assert_eq!(diagnose(&rule, input).len(), 2);
    }

    #[test]
    fn explicit_underscore_flags_asterisks() {
        let rule = EmphasisStyle::from_options(&serde_json::json!({ "style": "underscore" }));
        let input = "*em*\n";
        assert_eq!(diagnose(&rule, input).len(), 2);
    }
}
