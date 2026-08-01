//! `no-trailing-spaces` (MD009) — flag trailing spaces at the end of lines.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-trailing-spaces";

/// Flags trailing spaces at the end of lines.
pub struct NoTrailingSpaces {
    meta: RuleMeta,
}

impl NoTrailingSpaces {
    /// Construct the rule.
    pub fn new() -> Self {
        NoTrailingSpaces {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for NoTrailingSpaces {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoTrailingSpaces {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let mut byte_offset = 0u32;

        for line in text.split_inclusive('\n') {
            let line_len = line.len() as u32;
            let content = line
                .strip_suffix("\r\n")
                .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
            let trimmed = content.trim_end_matches([' ', '\t']);

            if content.len() > trimmed.len() {
                let start = byte_offset + trimmed.len() as u32;
                let end = byte_offset + content.len() as u32;
                cx.report(
                    Span::new(start, end),
                    "Trailing spaces found at the end of line.",
                );
            }
            byte_offset += line_len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn clean_lines_pass() {
        let input = "Line 1\nLine 2\n";
        assert!(diagnose(&NoTrailingSpaces::new(), input).is_empty());
    }

    #[test]
    fn trailing_spaces_flagged() {
        let input = "Line 1   \nLine 2\t\n";
        let diags = diagnose(&NoTrailingSpaces::new(), input);
        assert_eq!(diags.len(), 2);
    }
}
