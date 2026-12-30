//! `no-empty-links` (MD042) — flag links whose destination is empty or just `#`.
//!
//! Mirrors markdownlint: an inline link `[label]()` or `[label](#)` is empty; a reference
//! link `[label][ref]` / `[label][]` / `[label]` is empty when the resolved definition's
//! destination is `#` (references are resolved by the parser, so undefined ones stay as text
//! and — like markdownlint — are not checked).

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{
    LineMap, ReferenceKind, collect_definitions_cx, nodes_of_kind_cx, normalize_label,
    parse_inline_link, parse_reference,
};

/// The rule id.
pub const ID: &str = "no-empty-links";

/// Flags links with an empty or `#`-only destination.
pub struct NoEmptyLinks {
    meta: RuleMeta,
}

impl NoEmptyLinks {
    /// Construct the rule.
    pub fn new() -> Self {
        NoEmptyLinks {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoEmptyLinks {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoEmptyLinks {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let map = LineMap::from_context(root, cx);
        let definitions = collect_definitions_cx(root, &map, cx);
        let dest_is_hash = |label: &str| -> bool {
            let key = normalize_label(label);
            definitions
                .iter()
                .find(|d| d.label == key)
                .is_some_and(|d| d.destination.trim() == "#")
        };

        // Inline links `[label](dest)`.
        for link in nodes_of_kind_cx(root, NodeKind::LINK, cx) {
            let node_text = link.text();
            if let Some((_label, dest)) = parse_inline_link(node_text) {
                let dest = dest.trim();
                if dest.is_empty() || dest == "#" {
                    cx.report(
                        link.span(),
                        "Empty link: the link destination is empty or `#`.".to_string(),
                    );
                }
            }
        }
        // Reference links `[label][ref]` (full), `[label][]` (collapsed), `[label]` (shortcut).
        // The parser only keeps these as nodes when the reference is defined, so the
        // definition lookup below always succeeds — the undefined ones stay as text and are
        // not empty links, exactly like markdownlint.
        for node in nodes_of_kind_cx(root, NodeKind::LINK_REFERENCE, cx) {
            if let Some((label, kind)) = parse_reference(node.text()) {
                let empty = match kind {
                    ReferenceKind::Full | ReferenceKind::Collapsed | ReferenceKind::Shortcut => {
                        dest_is_hash(&label)
                    }
                };
                if empty {
                    cx.report(
                        node.span(),
                        "Empty link: the reference definition destination is `#`.".to_string(),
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
    fn empty_inline_link_flagged() {
        let input = "[empty]()\n";
        assert_eq!(diagnose(&NoEmptyLinks::new(), input).len(), 1);
    }

    #[test]
    fn hash_only_destination_flagged() {
        let input = "[hash](#)\n";
        assert_eq!(diagnose(&NoEmptyLinks::new(), input).len(), 1);
    }

    #[test]
    fn real_destination_passes() {
        let input = "[text](https://example.com)\n";
        assert!(diagnose(&NoEmptyLinks::new(), input).is_empty());
    }

    #[test]
    fn fragment_destination_passes() {
        let input = "[text](#section)\n";
        assert!(diagnose(&NoEmptyLinks::new(), input).is_empty());
    }

    #[test]
    fn full_reference_to_hash_flagged() {
        let input = "[text][ref]\n\n[ref]: #\n";
        assert_eq!(diagnose(&NoEmptyLinks::new(), input).len(), 1);
    }

    #[test]
    fn collapsed_reference_to_hash_flagged() {
        let input = "[text][]\n\n[text]: #\n";
        assert_eq!(diagnose(&NoEmptyLinks::new(), input).len(), 1);
    }

    #[test]
    fn reference_to_real_url_passes() {
        let input = "[text][ref]\n\n[ref]: https://example.com\n";
        assert!(diagnose(&NoEmptyLinks::new(), input).is_empty());
    }

    #[test]
    fn nested_label_empty_links_are_flagged() {
        assert_eq!(diagnose(&NoEmptyLinks::new(), "[a [b] c](#)\n").len(), 1);
        assert_eq!(
            diagnose(&NoEmptyLinks::new(), "[a [b] c][r]\n\n[r]: #\n").len(),
            1
        );
    }

    #[test]
    fn angle_and_title_forms_of_empty_destination() {
        assert_eq!(diagnose(&NoEmptyLinks::new(), "[x](<>)\n").len(), 1);
        assert_eq!(diagnose(&NoEmptyLinks::new(), "[x](<#>)\n").len(), 1);
        assert_eq!(
            diagnose(&NoEmptyLinks::new(), "[x](# \"title\")\n").len(),
            1
        );
    }

    #[test]
    fn undefined_reference_is_not_empty_link() {
        // markdownlint: an undefined reference's destination lookup fails → no error.
        let input = "[text][undef]\n";
        assert!(diagnose(&NoEmptyLinks::new(), input).is_empty());
    }
}
