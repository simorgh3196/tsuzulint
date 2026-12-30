//! `no-duplicate-heading` (MD024) — flag multiple headings with the same content.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{heading_inner_text, heading_level, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "no-duplicate-heading";

/// Flags headings whose text was already used by an earlier heading (by default across the whole
/// document; with `siblings_only`, only within the same heading-level section).
pub struct NoDuplicateHeading {
    meta: RuleMeta,
    siblings_only: bool,
}

impl NoDuplicateHeading {
    /// Construct the rule with default options.
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`siblings_only`).
    pub fn from_options(options: &Value) -> Self {
        let siblings_only = options
            .get("siblings_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        NoDuplicateHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            siblings_only,
        }
    }
}

impl Default for NoDuplicateHeading {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoDuplicateHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        // Per-level known texts, indexed 1..=6 (slot 0 unused).
        let mut known: Vec<Vec<String>> = vec![Vec::new(); 7];
        let mut active = 1usize;
        let mut last_level = 1usize;
        for heading in nodes_of_kind_cx(root, NodeKind::HEADING, cx) {
            let text = heading_inner_text(heading.text());
            let Some(level) = heading_level(heading.text()) else {
                continue;
            };
            let level = level as usize;
            if self.siblings_only {
                while last_level < level {
                    last_level += 1;
                    if let Some(slot) = known.get_mut(last_level) {
                        slot.clear();
                    }
                }
                while last_level > level {
                    if let Some(slot) = known.get_mut(last_level) {
                        slot.clear();
                    }
                    last_level -= 1;
                }
                active = level;
            }
            if known.get(active).is_some_and(|seen| seen.contains(&text)) {
                cx.report(
                    heading.span(),
                    format!("Multiple headings with the same content: \"{text}\"."),
                );
            } else if let Some(slot) = known.get_mut(active) {
                slot.push(text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn distinct_headings_pass() {
        let input = "# One\n\n## Two\n";
        assert!(diagnose(&NoDuplicateHeading::new(), input).is_empty());
    }

    #[test]
    fn duplicate_content_flagged_across_levels() {
        let input = "# Some text\n\n## Some text\n";
        let diags = diagnose(&NoDuplicateHeading::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn siblings_only_allows_same_text_in_different_sections() {
        let rule = NoDuplicateHeading::from_options(&serde_json::json!({ "siblings_only": true }));
        let input = "# Change log\n\n## 1.0.0\n\n### Features\n\n## 2.0.0\n\n### Features\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn siblings_only_flags_sibling_duplicates() {
        let rule = NoDuplicateHeading::from_options(&serde_json::json!({ "siblings_only": true }));
        let input = "# A\n\n## Section\n\n## Section\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }
    #[test]
    fn multiline_setext_duplicate_flagged() {
        let input = "Alpha\nBeta\n===\n\nAlpha\nBeta\n===\n";
        assert_eq!(diagnose(&NoDuplicateHeading::new(), input).len(), 1);
    }
}
