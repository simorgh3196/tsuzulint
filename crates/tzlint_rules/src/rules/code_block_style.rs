//! `code-block-style` (MD046) — flag inconsistent code block style (fenced vs indented).

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "code-block-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeStyle {
    Consistent,
    Fenced,
    Indented,
}

/// Flags code blocks that do not follow the specified style.
pub struct CodeBlockStyle {
    meta: RuleMeta,
    style: CodeStyle,
}

impl CodeBlockStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        CodeBlockStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::CODE]).for_language(Lang::JA),
            style: CodeStyle::Fenced,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "fenced" => CodeStyle::Fenced,
                "indented" => CodeStyle::Indented,
                _ => CodeStyle::Consistent,
            };
        }
        rule
    }
}

impl Default for CodeBlockStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for CodeBlockStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::CODE {
            return;
        }

        let text = node.text().trim();
        let is_fenced = text.starts_with("```") || text.starts_with("~~~");

        match self.style {
            CodeStyle::Fenced if !is_fenced => {
                ctx.report(node.span(), "Code block should be fenced");
            }
            CodeStyle::Indented if is_fenced => {
                ctx.report(node.span(), "Code block should be indented");
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn fenced_code_passes_fenced_style() {
        let source = "```js\nconst a = 1;\n```\n";
        let rule = CodeBlockStyle::from_options(&serde_json::json!({ "style": "fenced" }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn indented_code_flagged_under_fenced_style() {
        let source = "    const a = 1;\n";
        let rule = CodeBlockStyle::from_options(&serde_json::json!({ "style": "fenced" }));
        let diags = diagnose(&rule, source);
        assert_eq!(diags.len(), 1);
    }
}
