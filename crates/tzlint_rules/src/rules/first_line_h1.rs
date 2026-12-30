//! `first-line-h1` (MD041) — flag files whose first non-empty line is not a top-level heading.

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "first-line-h1";

/// Flags files whose first non-empty line (excluding YAML frontmatter) is not an H1 heading.
pub struct FirstLineH1 {
    meta: RuleMeta,
}

impl FirstLineH1 {
    /// Construct the rule.
    pub fn new() -> Self {
        FirstLineH1 {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for FirstLineH1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for FirstLineH1 {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        // Locate the first content line (absolute byte start + text), skipping YAML
        // frontmatter and blank lines.
        let mut lines: Vec<(usize, &str)> = Vec::new();
        let mut offset = 0usize;
        for chunk in text.split_inclusive('\n') {
            let content = chunk
                .strip_suffix("\r\n")
                .unwrap_or_else(|| chunk.strip_suffix('\n').unwrap_or(chunk));
            lines.push((offset, content));
            offset += chunk.len();
        }
        let first_idx = if lines.first().is_some_and(|(_, l)| l.trim() == "---") {
            let Some(close) = lines
                .get(1..)
                .and_then(|tail| tail.iter().position(|(_, l)| l.trim() == "---"))
            else {
                return; // unterminated frontmatter: nothing to check
            };
            lines.get(close + 2..).and_then(|tail| {
                tail.iter()
                    .position(|(_, l)| !l.trim().is_empty())
                    .map(|i| i + close + 2)
            })
        } else {
            lines.iter().position(|(_, l)| !l.trim().is_empty())
        };
        let Some((line_start, line_text)) = first_idx.and_then(|idx| lines.get(idx).copied())
        else {
            return;
        };

        // The line is an H1 only when a top-level HEADING node of level 1 covers it
        // (setext included, indented-code `#` lines excluded).
        let is_h1 = crate::md_util::nodes_of_kind_cx(root, NodeKind::HEADING, cx).any(|h| {
            let span = h.span();
            (span.start as usize) <= line_start
                && line_start < span.end as usize
                && crate::md_util::heading_level(h.text()) == Some(1)
                && h.parent().is_none_or(|p| p.kind() == NodeKind::ROOT)
        });
        if !is_h1 {
            cx.report(
                Span::new(line_start as u32, (line_start + line_text.len()) as u32),
                "First line in file should be a top-level heading (H1).",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn starts_with_h1_passes() {
        let input = "# Title\n\nSome paragraph.\n";
        assert!(diagnose(&FirstLineH1::new(), input).is_empty());
    }

    #[test]
    fn frontmatter_followed_by_h1_passes() {
        let input = "---\ntitle: Hi\n---\n\n# Title\n";
        assert!(diagnose(&FirstLineH1::new(), input).is_empty());
    }

    #[test]
    fn setext_h1_passes_and_indented_code_is_not_h1() {
        assert!(diagnose(&FirstLineH1::new(), "Title\n=====\n").is_empty());
        assert_eq!(diagnose(&FirstLineH1::new(), "    # Code\n").len(), 1);
        assert!(diagnose(&FirstLineH1::new(), "#\n").is_empty());
    }

    #[test]
    fn diagnostic_span_is_absolute() {
        let diags = diagnose(&FirstLineH1::new(), "\n\nBody\n");
        assert_eq!(diags.len(), 1);
        assert_eq!((diags[0].span.start, diags[0].span.end), (2, 6));
        let diags = diagnose(&FirstLineH1::new(), "---\ntitle: Hi\n---\n\nBody text\n");
        assert_eq!(diags.len(), 1);
        assert_eq!((diags[0].span.start, diags[0].span.end), (19, 28));
    }

    #[test]
    fn paragraph_first_flagged() {
        let input = "Some paragraph.\n\n# Title\n";
        let diags = diagnose(&FirstLineH1::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
