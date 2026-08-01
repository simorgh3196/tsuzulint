//! `first-line-h1` (MD041) — flag files whose first non-empty line is not a top-level heading.

use tzlint_ast::morphology::Lang;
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
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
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
        let mut lines = text.lines();

        // Skip YAML frontmatter if present
        let mut first_line = match lines.next() {
            Some(l) => l,
            None => return,
        };

        if first_line.trim() == "---" {
            let mut in_frontmatter = true;
            for l in lines.by_ref() {
                if l.trim() == "---" {
                    in_frontmatter = false;
                    break;
                }
            }
            if in_frontmatter {
                return;
            }
            first_line = match lines.find(|l| !l.trim().is_empty()) {
                Some(l) => l,
                None => return,
            };
        } else {
            while first_line.trim().is_empty() {
                first_line = match lines.next() {
                    Some(l) => l,
                    None => return,
                };
            }
        }

        let trimmed = first_line.trim_start();
        let is_h1 = trimmed.starts_with("# ") || trimmed.starts_with("#\t");
        if !is_h1 {
            cx.report(
                Span::new(0, first_line.len() as u32),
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
    fn paragraph_first_flagged() {
        let input = "Some paragraph.\n\n# Title\n";
        let diags = diagnose(&FirstLineH1::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
