//! `no-trailing-spaces` (MD009) — flag trailing spaces at the end of lines.

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, code_lines_cx};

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
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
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
        let map = LineMap::from_context(root, cx);
        let code = code_lines_cx(root, &map, cx);
        let mut byte_offset = 0u32;

        for (index, line) in text.split_inclusive('\n').enumerate() {
            let line_len = line.len() as u32;
            // Code-block bodies are exempt (fenced and indented alike).
            if code.get(index).copied().unwrap_or(false) {
                byte_offset += line_len;
                continue;
            }
            let content = line
                .strip_suffix("\r\n")
                .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
            let trimmed = content.trim_end_matches([' ', '\t']);
            let trailing = &content[trimmed.len()..];
            // Exactly two trailing spaces are a Markdown hard break, allowed by default
            // (`br_spaces: 2`); one or three-or-more still report.
            if !trailing.is_empty() && trailing != "  " {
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
    fn code_block_body_is_exempt() {
        assert!(diagnose(&NoTrailingSpaces::new(), "~~~text\nvalue   \n~~~\n").is_empty());
        assert!(diagnose(&NoTrailingSpaces::new(), "para\n\n    value   \n").is_empty());
    }

    #[test]
    fn two_space_hard_break_is_allowed() {
        assert!(diagnose(&NoTrailingSpaces::new(), "first  \nsecond\n").is_empty());
        assert_eq!(
            diagnose(&NoTrailingSpaces::new(), "first \nsecond\n").len(),
            1
        );
        assert_eq!(
            diagnose(&NoTrailingSpaces::new(), "first   \nsecond\n").len(),
            1
        );
    }

    #[test]
    fn trailing_spaces_flagged() {
        let input = "Line 1   \nLine 2\t\n";
        let diags = diagnose(&NoTrailingSpaces::new(), input);
        assert_eq!(diags.len(), 2);
    }
}
