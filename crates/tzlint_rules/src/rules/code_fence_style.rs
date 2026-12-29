//! `code-fence-style` (MD048) — flag inconsistent code fence characters (backtick vs tilde).

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind_cx;

/// The rule id.
pub const ID: &str = "code-fence-style";

/// Flags fenced code blocks whose fence character does not match the configured (or first) one.
pub struct CodeFenceStyle {
    meta: RuleMeta,
    style: String,
}

impl CodeFenceStyle {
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
        CodeFenceStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            style,
        }
    }
}

impl Default for CodeFenceStyle {
    fn default() -> Self {
        Self::new()
    }
}

fn fence_style(text: &str) -> Option<&'static str> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('`') {
        Some("backtick")
    } else if trimmed.starts_with('~') {
        Some("tilde")
    } else {
        None
    }
}

impl Rule for CodeFenceStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut expected = self.style.clone();
        for code in nodes_of_kind_cx(root, NodeKind::CODE, cx) {
            let Some(actual) = fence_style(code.text()) else {
                continue; // indented code block
            };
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
    fn consistent_backticks_pass() {
        let input = "```rust\ncode\n```\n\n```text\nmore\n```\n";
        assert!(diagnose(&CodeFenceStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_fences_flagged() {
        let input = "```rust\ncode\n```\n\n~~~text\nmore\n~~~\n";
        let diags = diagnose(&CodeFenceStyle::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn explicit_tilde_style() {
        let rule = CodeFenceStyle::from_options(&serde_json::json!({ "style": "tilde" }));
        let input = "```rust\ncode\n```\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }
}
