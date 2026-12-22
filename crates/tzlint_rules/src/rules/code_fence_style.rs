//! `code-fence-style` (MD048) — flag inconsistent code fence character (backtick vs tilde).

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "code-fence-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FenceStyle {
    Consistent,
    Backtick,
    Tilde,
}

/// Flags code fences that do not use the configured character.
pub struct CodeFenceStyle {
    meta: RuleMeta,
    style: FenceStyle,
}

impl CodeFenceStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        CodeFenceStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::CODE]).for_language(Lang::JA),
            style: FenceStyle::Backtick,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "backtick" => FenceStyle::Backtick,
                "tilde" => FenceStyle::Tilde,
                _ => FenceStyle::Consistent,
            };
        }
        rule
    }
}

impl Default for CodeFenceStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for CodeFenceStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::CODE {
            return;
        }

        let text = node.text().trim();
        if text.starts_with("~~~") {
            if self.style == FenceStyle::Backtick {
                ctx.report(node.span(), "Code fence should use backtick '`'");
            }
        } else if text.starts_with("```") && self.style == FenceStyle::Tilde {
            ctx.report(node.span(), "Code fence should use tilde '~'");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn backtick_fence_passes_backtick_style() {
        let source = "```js\nconst a = 1;\n```\n";
        let rule = CodeFenceStyle::from_options(&serde_json::json!({ "style": "backtick" }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn tilde_fence_flagged_under_backtick_style() {
        let source = "~~~js\nconst a = 1;\n~~~\n";
        let rule = CodeFenceStyle::from_options(&serde_json::json!({ "style": "backtick" }));
        let diags = diagnose(&rule, source);
        assert_eq!(diags.len(), 1);
    }
}
