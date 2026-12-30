//! `code-block-style` (MD046) — flag inconsistent code block styles (fenced vs indented).

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind_cx;

/// The rule id.
pub const ID: &str = "code-block-style";

/// Flags code blocks whose style does not match the configured (or first) style.
pub struct CodeBlockStyle {
    meta: RuleMeta,
    style: String,
}

impl CodeBlockStyle {
    /// Construct the rule with default options (`style: "consistent"`).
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
        CodeBlockStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            style,
        }
    }
}

impl Default for CodeBlockStyle {
    fn default() -> Self {
        Self::new()
    }
}

fn block_style(text: &str) -> &'static str {
    // A fence may be indented by at most three spaces; four or more (or a tab) is an
    // indented code block even when its content looks like a fence.
    let leading_spaces = text.len() - text.trim_start_matches(' ').len();
    if text.starts_with('\t') || leading_spaces >= 4 {
        return "indented";
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        "fenced"
    } else {
        "indented"
    }
}

impl Rule for CodeBlockStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut expected = self.style.clone();
        for code in nodes_of_kind_cx(root, NodeKind::CODE, cx) {
            let actual = block_style(code.text());
            if expected == "consistent" {
                expected = actual.to_string();
            }
            if actual != expected.as_str() {
                cx.report(
                    code.span(),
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
    fn consistent_fenced_passes() {
        let input = "```rust\ncode\n```\n\n```text\nmore\n```\n";
        assert!(diagnose(&CodeBlockStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_styles_flagged() {
        let input = "```rust\ncode\n```\n\n    indented\n";
        let diags = diagnose(&CodeBlockStyle::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn indented_fence_lines_are_indented_code() {
        let rule = CodeBlockStyle::from_options(&serde_json::json!({ "style": "indented" }));
        assert!(diagnose(&rule, "    ```\n    example\n    ```\n").is_empty());
        let input = "    ```\n    example\n    ```\n\n```rust\ncode\n```\n";
        assert_eq!(diagnose(&CodeBlockStyle::new(), input).len(), 1);
    }

    #[test]
    fn explicit_fenced_style() {
        let rule = CodeBlockStyle::from_options(&serde_json::json!({ "style": "fenced" }));
        let input = "    indented\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }
}
