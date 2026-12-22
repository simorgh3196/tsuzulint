//! `line-length` (MD013) — flag lines exceeding the maximum line length.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "line-length";

/// Flags lines exceeding the specified maximum length.
pub struct LineLength {
    meta: RuleMeta,
    line_length: usize,
}

impl LineLength {
    /// Construct the rule.
    pub fn new() -> Self {
        LineLength {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
            line_length: 80,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(len) = options
            .get("line_length")
            .or_else(|| options.get("line-length"))
            .and_then(|v| v.as_u64())
        {
            rule.line_length = len as usize;
        }
        rule
    }
}

impl Default for LineLength {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for LineLength {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let source = &ctx.ast().text;
        let mut byte_offset = 0;

        for line in source.split('\n') {
            let line_len = line.trim_end_matches('\r').chars().count();
            if line_len > self.line_length {
                let start = byte_offset;
                let end = byte_offset + line.len();
                ctx.report(
                    Span::new(start as u32, end as u32),
                    format!("Line length exceeds {} characters", self.line_length),
                );
            }
            byte_offset += line.len() + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn short_line_passes() {
        let source = "Short line\n";
        assert!(diagnose(&LineLength::new(), source).is_empty());
    }

    #[test]
    fn long_line_flagged() {
        let source = "a".repeat(100) + "\n";
        let diags = diagnose(&LineLength::new(), &source);
        assert_eq!(diags.len(), 1);
    }
}
