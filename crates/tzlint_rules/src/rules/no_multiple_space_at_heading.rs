//! `no-multiple-space-at-heading` (MD019) — flag ATX style headings with multiple spaces after hashes.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-multiple-space-at-heading";

/// Flags ATX headings with multiple spaces after `#` (e.g. `#   Heading`).
pub struct NoMultipleSpaceAtHeading {
    meta: RuleMeta,
}

impl NoMultipleSpaceAtHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMultipleSpaceAtHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::HEADING]),
        }
    }
}

impl Default for NoMultipleSpaceAtHeading {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoMultipleSpaceAtHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = node.text().trim_start();
        if text.starts_with('#') {
            let hashes = text.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) {
                let rest = &text[hashes..];
                // Multiple means two or more space/tab characters in a row; a single tab
                // is one space-equivalent.
                let ws = rest
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
                if ws >= 2 {
                    cx.report(
                        node.span(),
                        "Multiple spaces after hash on ATX style heading.",
                    );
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
    fn valid_heading_passes() {
        let input = "# Heading\n";
        assert!(diagnose(&NoMultipleSpaceAtHeading::new(), input).is_empty());
    }

    #[test]
    fn single_tab_is_one_space() {
        assert!(diagnose(&NoMultipleSpaceAtHeading::new(), "#\tHeading\n").is_empty());
        assert_eq!(
            diagnose(&NoMultipleSpaceAtHeading::new(), "# \tHeading\n").len(),
            1
        );
    }

    #[test]
    fn multiple_spaces_flagged() {
        let input = "#   Heading\n";
        let diags = diagnose(&NoMultipleSpaceAtHeading::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
