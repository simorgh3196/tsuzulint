//! `table-pipe-style` (MD055) — flag inconsistent table pipe style.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "table-pipe-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeStyle {
    Consistent,
    LeadingAndTrailing,
    NoLeadingOrTrailing,
}

/// Flags table rows that do not follow the specified pipe style.
pub struct TablePipeStyle {
    meta: RuleMeta,
    style: PipeStyle,
}

impl TablePipeStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        TablePipeStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TABLE])
                .for_language(Lang::JA),
            style: PipeStyle::LeadingAndTrailing,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "leading_and_trailing" => PipeStyle::LeadingAndTrailing,
                "no_leading_or_trailing" => PipeStyle::NoLeadingOrTrailing,
                _ => PipeStyle::Consistent,
            };
        }
        rule
    }
}

impl Default for TablePipeStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for TablePipeStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::TABLE {
            return;
        }

        let text = node.text();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let has_leading = trimmed.starts_with('|');
            let has_trailing = trimmed.ends_with('|');

            match self.style {
                PipeStyle::LeadingAndTrailing if !has_leading || !has_trailing => {
                    ctx.report(
                        node.span(),
                        "Table rows should have leading and trailing pipes '|'",
                    );
                    break;
                }
                PipeStyle::NoLeadingOrTrailing if has_leading || has_trailing => {
                    ctx.report(
                        node.span(),
                        "Table rows should not have leading or trailing pipes '|'",
                    );
                    break;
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
    fn leading_and_trailing_pipes_pass() {
        let source = "| A | B |\n|---|---|\n| 1 | 2 |\n";
        assert!(diagnose(&TablePipeStyle::new(), source).is_empty());
    }

    #[test]
    fn missing_leading_pipe_flagged() {
        let source = "A | B |\n---|---\n1 | 2 |\n";
        let diags = diagnose(&TablePipeStyle::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
