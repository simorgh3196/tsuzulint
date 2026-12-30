//! `no-space-in-links` (MD039) — flag whitespace at the edges of link/image labels.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{matching_bracket_close, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "no-space-in-links";

/// Flags `[ text ](url)`-style labels that start or end with whitespace.
pub struct NoSpaceInLinks {
    meta: RuleMeta,
}

impl NoSpaceInLinks {
    /// Construct the rule.
    pub fn new() -> Self {
        NoSpaceInLinks {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoSpaceInLinks {
    fn default() -> Self {
        Self::new()
    }
}

/// The label text (with leading/trailing whitespace preserved) of an inline link/image node, or
/// `None` if the node text does not start with a label.
fn label_text(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('!').unwrap_or(text);
    let open = rest.find('[')?;
    if open != 0 {
        return None;
    }
    let close = matching_bracket_close(rest, open)?;
    Some(&rest[open + 1..close])
}

impl Rule for NoSpaceInLinks {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        for node in nodes_of_kind_cx(root, NodeKind::LINK, cx)
            .chain(nodes_of_kind_cx(root, NodeKind::IMAGE, cx))
            .chain(nodes_of_kind_cx(root, NodeKind::LINK_REFERENCE, cx))
            .chain(nodes_of_kind_cx(root, NodeKind::IMAGE_REFERENCE, cx))
        {
            let text = node.text();
            // Bare-URL autolinks (`https://…`, `<https://…>`) have no label; skip them.
            let Some(label) = label_text(text) else {
                continue;
            };
            let label_start =
                node.span().start as usize + if text.starts_with('!') { 2 } else { 1 };
            let ws_start: usize = label
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            if ws_start > 0 {
                cx.report(
                    tzlint_ast::Span::new(label_start as u32, (label_start + ws_start) as u32),
                    "Spaces inside link text: label starts with whitespace.",
                );
            }
            let ws_end: usize = label
                .bytes()
                .rev()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            if ws_end > 0 && ws_start < label.len() {
                let label_end = label_start + label.len();
                cx.report(
                    tzlint_ast::Span::new((label_end - ws_end) as u32, label_end as u32),
                    "Spaces inside link text: label ends with whitespace.",
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn clean_labels_pass() {
        let input = "[text](https://example.com) ![alt](img.png)\n";
        assert!(diagnose(&NoSpaceInLinks::new(), input).is_empty());
    }

    #[test]
    fn leading_space_flagged() {
        let input = "[ text](https://example.com)\n";
        assert_eq!(diagnose(&NoSpaceInLinks::new(), input).len(), 1);
    }

    #[test]
    fn trailing_space_flagged() {
        let input = "[text ](https://example.com)\n";
        assert_eq!(diagnose(&NoSpaceInLinks::new(), input).len(), 1);
    }

    #[test]
    fn nested_and_escaped_labels_are_spanned_fully() {
        assert_eq!(diagnose(&NoSpaceInLinks::new(), "[a [b] ](url)\n").len(), 1);
        assert_eq!(diagnose(&NoSpaceInLinks::new(), "[a \\] ](url)\n").len(), 1);
    }

    #[test]
    fn reference_forms_are_checked() {
        assert_eq!(
            diagnose(&NoSpaceInLinks::new(), "[ text ][ref]\n\n[ref]: /target\n").len(),
            2
        );
        assert_eq!(
            diagnose(&NoSpaceInLinks::new(), "![ alt ][ref]\n\n[ref]: /target\n").len(),
            2
        );
    }

    #[test]
    fn whitespace_only_label_reports_once() {
        let input = "[ ](https://example.com)\n";
        assert_eq!(diagnose(&NoSpaceInLinks::new(), input).len(), 1);
    }

    #[test]
    fn image_label_flagged() {
        let input = "![ alt](img.png)\n";
        assert_eq!(diagnose(&NoSpaceInLinks::new(), input).len(), 1);
    }
}
