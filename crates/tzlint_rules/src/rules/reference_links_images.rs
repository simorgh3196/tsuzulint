//! `reference-links-images` (MD052) — flag reference links/images whose label has no
//! definition.
//!
//! Mirrors markdownlint: full (`[text][ref]`) and collapsed (`[text][]`) references are
//! checked by default; shortcut (`[text]`) references only with `shortcut_syntax` enabled.
//! Labels in `ignored_labels` (default `x`) are exempt. The parser keeps undefined
//! references as plain text, so this rule scans text runs with the shared reference scanner
//! and reports each undefined label once per occurrence.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{
    LineMap, ReferenceKind, collect_definitions_cx, find_references, nodes_of_kind_cx,
    normalize_label,
};

/// The rule id.
pub const ID: &str = "reference-links-images";

/// Flags references that resolve to no definition.
pub struct ReferenceLinksImages {
    meta: RuleMeta,
    shortcut_syntax: bool,
    ignored_labels: Vec<String>,
}

impl ReferenceLinksImages {
    /// Construct the rule with default options.
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`shortcut_syntax`, `ignored_labels`).
    pub fn from_options(options: &Value) -> Self {
        let shortcut_syntax = options
            .get("shortcut_syntax")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ignored_labels = options
            .get("ignored_labels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(normalize_label)
                    .collect()
            })
            .unwrap_or_else(|| vec!["x".to_string()]);
        ReferenceLinksImages {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            shortcut_syntax,
            ignored_labels,
        }
    }
}

impl Default for ReferenceLinksImages {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for ReferenceLinksImages {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::from_context(root, cx);
        let definitions = collect_definitions_cx(root, &map, cx);
        let defined: Vec<String> = definitions.into_iter().map(|d| d.label).collect();

        // Scan the whole region text rather than per-TEXT-node runs: a reference whose
        // label contains emphasis (`[**text**][missing]`) is split across several TEXT
        // nodes, and only the joined scan sees the full reference. Hits overlapping code
        // spans are skipped; inline links produce no hits (their `[label]` is followed
        // by `(`), and defined references resolve through `defined` below.
        let excluded: Vec<(usize, usize)> = nodes_of_kind_cx(root, NodeKind::CODE, cx)
            .chain(nodes_of_kind_cx(root, NodeKind::INLINE_CODE, cx))
            .map(|n| (n.span().start as usize, n.span().end as usize))
            .collect();
        let base = root.span().start as usize;
        for hit in find_references(text) {
            let (hit_start, hit_end) = (base + hit.start, base + hit.end);
            if excluded.iter().any(|&(s, e)| hit_start < e && s < hit_end) {
                continue;
            }
            let is_shortcut = hit.kind == ReferenceKind::Shortcut;
            if is_shortcut && !self.shortcut_syntax {
                continue;
            }
            let label = normalize_label(&hit.label);
            if defined.contains(&label) || self.ignored_labels.contains(&label) {
                continue;
            }
            cx.report(
                tzlint_ast::Span::new(hit_start as u32, hit_end as u32),
                format!("Missing link or image reference definition: \"{label}\""),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn undefined_full_reference_flagged() {
        let input = "[text][undef]\n";
        let diags = diagnose(&ReferenceLinksImages::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("undef"));
    }

    #[test]
    fn undefined_collapsed_reference_flagged() {
        let input = "[text][]\n";
        assert_eq!(diagnose(&ReferenceLinksImages::new(), input).len(), 1);
    }

    #[test]
    fn shortcut_not_flagged_by_default() {
        let input = "[text]\n";
        assert!(diagnose(&ReferenceLinksImages::new(), input).is_empty());
    }

    #[test]
    fn shortcut_flagged_with_shortcut_syntax() {
        let rule =
            ReferenceLinksImages::from_options(&serde_json::json!({ "shortcut_syntax": true }));
        assert_eq!(diagnose(&rule, "[text]\n").len(), 1);
    }

    #[test]
    fn defined_reference_passes() {
        let input = "[text][ref]\n\n[ref]: https://e.x\n";
        assert!(diagnose(&ReferenceLinksImages::new(), input).is_empty());
    }

    #[test]
    fn undefined_image_reference_flagged() {
        let input = "![img][undef]\n";
        assert_eq!(diagnose(&ReferenceLinksImages::new(), input).len(), 1);
    }

    #[test]
    fn ignored_label_x_passes() {
        let input = "[x][x]\n";
        assert!(diagnose(&ReferenceLinksImages::new(), input).is_empty());
    }

    #[test]
    fn ignored_labels_are_normalized() {
        let rule =
            ReferenceLinksImages::from_options(&serde_json::json!({ "ignored_labels": ["TODO"] }));
        assert!(diagnose(&rule, "[text][TODO]\n").is_empty());
    }

    #[test]
    fn full_reference_with_emphasis_label_is_checked() {
        let diags = diagnose(&ReferenceLinksImages::new(), "[**text**][missing]\n");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("missing"));
        assert!(diagnose(&ReferenceLinksImages::new(), "`[text][missing]`\n").is_empty());
    }

    #[test]
    fn labels_are_case_insensitive() {
        let input = "[text][REF]\n\n[ref]: https://e.x\n";
        assert!(diagnose(&ReferenceLinksImages::new(), input).is_empty());
    }
}
