//! `heading-increment` (MD001) — flag heading levels that increment by more than one level at a time.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::heading_level;

/// The rule id.
pub const ID: &str = "heading-increment";

/// Flags heading levels that increment by more than one level (e.g. H1 followed by H3).
pub struct HeadingIncrement {
    meta: RuleMeta,
}

impl HeadingIncrement {
    /// Construct the rule.
    pub fn new() -> Self {
        HeadingIncrement {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for HeadingIncrement {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HeadingIncrement {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut visited = vec![false; cx.ast().len()];
        if let Some(slot) = visited.get_mut(root.id().0 as usize) {
            *slot = true;
        }
        let mut stack = vec![root];
        let mut prev_level: Option<u32> = None;

        while let Some(node) = stack.pop() {
            if node.kind() == NodeKind::HEADING
                && let Some(level) = heading_level(node.text())
            {
                if let Some(prev) = prev_level
                    && level > prev + 1
                {
                    cx.report(
                        node.span(),
                        format!(
                            "Heading levels should increment by only one level at a time; expected H{}, got H{}.",
                            prev + 1,
                            level
                        ),
                    );
                }
                prev_level = Some(level);
            }

            // Traverse children in reverse for pre-order stack processing
            let children: Vec<_> = node.children().collect();
            for child in children.into_iter().rev() {
                if let Some(slot) = visited.get_mut(child.id().0 as usize)
                    && !*slot
                {
                    *slot = true;
                    stack.push(child);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_increments_pass() {
        let input = "# H1\n\n## H2\n\n### H3\n\n# Back to H1\n";
        assert!(diagnose(&HeadingIncrement::new(), input).is_empty());
    }

    #[test]
    fn setext_headings_count_in_the_chain() {
        assert!(diagnose(&HeadingIncrement::new(), "# A\n\nB\n---\n\n### C\n").is_empty());
        assert_eq!(
            diagnose(&HeadingIncrement::new(), "B\n===\n\n### C\n").len(),
            1
        );
        assert_eq!(
            diagnose(&HeadingIncrement::new(), "A\nB\n---\n\n#### D\n").len(),
            1
        );
    }

    #[test]
    fn skipped_level_flags_warning() {
        let input = "# H1\n\n### H3\n";
        let diags = diagnose(&HeadingIncrement::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("expected H2, got H3"));
    }
}
