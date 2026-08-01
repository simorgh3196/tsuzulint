//! `no-multiple-blanks` (MD012) — flag multiple consecutive blank lines.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-multiple-blanks";

/// Flags consecutive blank lines beyond 1 blank line.
pub struct NoMultipleBlanks {
    meta: RuleMeta,
}

impl NoMultipleBlanks {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMultipleBlanks {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for NoMultipleBlanks {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoMultipleBlanks {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let mut consecutive_blanks = 0;
        let mut byte_offset = 0u32;

        for line in text.split_inclusive('\n') {
            let line_len = line.len() as u32;
            let content = line
                .strip_suffix("\r\n")
                .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
            if content.trim().is_empty() {
                consecutive_blanks += 1;
                if consecutive_blanks > 1 {
                    cx.report(
                        Span::new(byte_offset, byte_offset + line_len),
                        "Multiple consecutive blank lines found.",
                    );
                }
            } else {
                consecutive_blanks = 0;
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
    fn single_blank_line_passes() {
        let input = "Line 1\n\nLine 2\n";
        assert!(diagnose(&NoMultipleBlanks::new(), input).is_empty());
    }

    #[test]
    fn multiple_blank_lines_flagged() {
        let input = "Line 1\n\n\nLine 2\n";
        let diags = diagnose(&NoMultipleBlanks::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
