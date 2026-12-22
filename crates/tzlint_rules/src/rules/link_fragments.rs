//! `link-fragments` (MD051) — flag invalid internal link fragments (anchors).

use std::collections::HashSet;
use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "link-fragments";

/// Flags internal anchor links that do not target existing headings.
pub struct LinkFragments {
    meta: RuleMeta,
}

impl LinkFragments {
    /// Construct the rule.
    pub fn new() -> Self {
        LinkFragments {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for LinkFragments {
    fn default() -> Self {
        Self::new()
    }
}

fn to_anchor(text: &str) -> String {
    let raw = text.trim_start_matches('#').trim().to_lowercase();
    raw.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

impl Rule for LinkFragments {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        // Collect all heading anchors
        let mut anchors = HashSet::new();
        for child in node.children() {
            if child.kind() == NodeKind::HEADING {
                let text = child.text();
                anchors.insert(to_anchor(text));
            }
        }

        // Check internal links
        let mut stack = vec![node];
        while let Some(current) = stack.pop() {
            if current.kind() == NodeKind::LINK {
                let text = current.text();
                if let Some(pos) = text.find("](#") {
                    let fragment = to_anchor(text[pos + 3..].trim_end_matches(')'));
                    if !anchors.contains(&fragment) {
                        ctx.report(
                            current.span(),
                            format!("Link fragment '#{}' does not match any heading", fragment),
                        );
                    }
                }
            }
            for child in current.children() {
                stack.push(child);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_link_fragment_passes() {
        let source = "# Heading\n\n[Link](#heading)\n";
        assert!(diagnose(&LinkFragments::new(), source).is_empty());
    }

    #[test]
    fn invalid_link_fragment_flagged() {
        let source = "# Heading\n\n[Link](#missing)\n";
        let diags = diagnose(&LinkFragments::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
