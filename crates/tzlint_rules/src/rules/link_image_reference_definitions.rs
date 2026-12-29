//! `link-image-reference-definitions` (MD053) — flag reference definitions that are unused
//! or defined more than once.
//!
//! Mirrors markdownlint: a definition is "used" when any full/collapsed/shortcut reference
//! (including undefined ones, which the parser keeps as text) resolves to its label.
//! Definitions whose label is in `ignored_definitions` (default `//`) are exempt. A label
//! defined more than once reports every definition after the first as a duplicate.

use crate::md_util::{
    LineMap, collect_definitions_cx, find_references, nodes_of_kind_cx, normalize_label,
    parse_reference,
};
use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "link-image-reference-definitions";

/// Flags unused and duplicate reference definitions.
pub struct LinkImageReferenceDefinitions {
    meta: RuleMeta,
    ignored_definitions: Vec<String>,
}

impl LinkImageReferenceDefinitions {
    /// Construct the rule with default options.
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`ignored_definitions`).
    pub fn from_options(options: &Value) -> Self {
        let ignored_definitions = options
            .get("ignored_definitions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(normalize_label)
                    .collect()
            })
            .unwrap_or_else(|| vec!["//".to_string()]);
        LinkImageReferenceDefinitions {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            ignored_definitions,
        }
    }
}

impl Default for LinkImageReferenceDefinitions {
    fn default() -> Self {
        Self::new()
    }
}

/// The label a reference node (`[text][ref]`, `[text][]`, `[text]`, image forms) resolves to,
/// normalized for comparison.
fn reference_label(node: NodeRef<'_>) -> Option<String> {
    parse_reference(node.text()).map(|(label, _)| normalize_label(&label))
}

impl Rule for LinkImageReferenceDefinitions {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::from_context(root, cx);
        let definitions = collect_definitions_cx(root, &map, cx);

        // Used labels: resolved references (LINK_REFERENCE/IMAGE_REFERENCE) plus any
        // reference syntax that survived as text (i.e. undefined ones).
        let mut used: Vec<String> = Vec::new();
        for node in nodes_of_kind_cx(root, NodeKind::LINK_REFERENCE, cx).chain(nodes_of_kind_cx(
            root,
            NodeKind::IMAGE_REFERENCE,
            cx,
        )) {
            if let Some(label) = reference_label(node)
                && !used.contains(&label)
            {
                used.push(label);
            }
        }
        for node in nodes_of_kind_cx(root, NodeKind::TEXT, cx) {
            // TEXT spans exclude a preceding escape backslash (the span of `\[ref]`'s text
            // is `[ref]`), so widen the scan window over the document to include any
            // backslash run immediately before the node; `find_references` then sees the
            // escape. Only labels are used here, so the shifted offsets do not matter.
            let node_start = node.span().start as usize;
            let mut scan_start = node_start;
            while scan_start > 0 && text.as_bytes().get(scan_start - 1) == Some(&b'\\') {
                scan_start -= 1;
            }
            // Region ASTs (e.g. CSV columns) carry document-absolute spans over a shorter
            // region text; fall back to the node's own text when the widened window does
            // not lie inside `text`.
            let scan_text = text
                .get(scan_start..node.span().end as usize)
                .unwrap_or_else(|| node.text());
            for hit in find_references(scan_text) {
                let label = normalize_label(&hit.label);
                if !used.contains(&label) {
                    used.push(label);
                }
            }
        }

        let mut seen: Vec<String> = Vec::new();
        for definition in definitions {
            let label = definition.label.clone();
            let ignored = self.ignored_definitions.contains(&definition.label);
            let line_start = map.line_start(definition.line);
            let line_end = line_start + map.line(definition.line).len();
            let span = tzlint_ast::Span::new(line_start as u32, line_end as u32);
            if seen.contains(&label) && !ignored {
                cx.report(
                    span,
                    format!("Duplicate link or image reference definition: \"{label}\""),
                );
            } else if !used.contains(&label) && !ignored {
                cx.report(
                    span,
                    format!("Unused link or image reference definition: \"{label}\""),
                );
            }
            seen.push(label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn unused_definition_flagged() {
        let input = "[ref]: https://e.x\n";
        let diags = diagnose(&LinkImageReferenceDefinitions::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Unused"));
    }

    #[test]
    fn used_definition_passes() {
        let input = "[text][ref]\n\n[ref]: https://e.x\n";
        assert!(diagnose(&LinkImageReferenceDefinitions::new(), input).is_empty());
    }

    #[test]
    fn collapsed_reference_counts_as_use() {
        let input = "[text][]\n\n[text]: https://e.x\n";
        assert!(diagnose(&LinkImageReferenceDefinitions::new(), input).is_empty());
    }

    #[test]
    fn shortcut_reference_counts_as_use() {
        let input = "[text]\n\n[text]: https://e.x\n";
        assert!(diagnose(&LinkImageReferenceDefinitions::new(), input).is_empty());
    }

    #[test]
    fn image_reference_counts_as_use() {
        let input = "![alt][ref]\n\n[ref]: https://e.x\n";
        assert!(diagnose(&LinkImageReferenceDefinitions::new(), input).is_empty());
    }

    #[test]
    fn duplicate_definition_flagged() {
        // markdownlint: the first definition is unused and the second is a duplicate → both
        // report.
        let input = "[ref]: https://e.x\n\n[ref]: https://e.y\n";
        let diags = diagnose(&LinkImageReferenceDefinitions::new(), input);
        assert_eq!(diags.len(), 2);
        assert!(diags.iter().any(|d| d.message.contains("Duplicate")));
        assert!(diags.iter().any(|d| d.message.contains("Unused")));
    }

    #[test]
    fn duplicate_used_definition_only_flags_duplicate() {
        let input = "[text][ref]\n\n[ref]: https://e.x\n\n[ref]: https://e.y\n";
        let diags = diagnose(&LinkImageReferenceDefinitions::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Duplicate"));
    }

    #[test]
    fn escaped_bracket_is_not_a_use() {
        let input = "\\[ref]\n\n[ref]: https://e.x\n";
        let diags = diagnose(&LinkImageReferenceDefinitions::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Unused"));
    }

    #[test]
    fn ignored_definitions_are_normalized() {
        let rule = LinkImageReferenceDefinitions::from_options(
            &serde_json::json!({ "ignored_definitions": ["COMMENT"] }),
        );
        assert!(diagnose(&rule, "[COMMENT]: https://e.x\n").is_empty());
    }

    #[test]
    fn ignored_definition_passes() {
        let input = "[//]: # (comment)\n";
        assert!(diagnose(&LinkImageReferenceDefinitions::new(), input).is_empty());
    }
}
