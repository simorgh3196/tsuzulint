//! `descriptive-link-text` (MD059) — flag links whose text is not descriptive.
//!
//! Mirrors markdownlint: a link's label text is normalized (lowercased, every run of
//! non-word characters collapsed to a space) and compared against a prohibited list —
//! `click here`, `here`, `link`, `more` by default. Labels containing a code span or inline
//! HTML are exempt, and autolinks / images / undefined references are never checked.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::matching_bracket_close;

/// The rule id.
pub const ID: &str = "descriptive-link-text";

/// The default prohibited link texts (markdownlint's `prohibited_texts` default).
const DEFAULT_PROHIBITED: &[&str] = &["click here", "here", "link", "more"];

/// Normalize a link text the way markdownlint's MD059 does: lowercase, every run of characters
/// that is not an ASCII word character becomes a single space, whitespace collapses, trimmed.
fn normalize_link_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The label of a link node: the text between the first `[` and its matching `]`.
fn label_of(node_text: &str) -> Option<&str> {
    if !node_text.starts_with('[') {
        return None;
    }
    let close = matching_bracket_close(node_text, 0)?;
    Some(&node_text[1..close])
}

/// Flags links whose (normalized) label text is in the prohibited list.
pub struct DescriptiveLinkText {
    meta: RuleMeta,
    prohibited: Vec<String>,
}

impl DescriptiveLinkText {
    /// Construct the rule with the default prohibited texts.
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`prohibited_texts`).
    pub fn from_options(options: &Value) -> Self {
        let prohibited = options
            .get("prohibited_texts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(normalize_link_text)
                    .collect()
            })
            .unwrap_or_else(|| {
                DEFAULT_PROHIBITED
                    .iter()
                    .map(|s| normalize_link_text(s))
                    .collect()
            });
        DescriptiveLinkText {
            meta: RuleMeta::new(
                ID,
                Severity::Warning,
                vec![NodeKind::LINK, NodeKind::LINK_REFERENCE],
            ),
            prohibited,
        }
    }
}

impl Default for DescriptiveLinkText {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for DescriptiveLinkText {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        if self.prohibited.is_empty() {
            return;
        }
        let text = node.text();
        // Autolinks (`<https://…>`) and bare URLs have no label; both start with `<` or the
        // scheme, never `[`.
        if !text.starts_with('[') {
            return;
        }
        let Some(label) = label_of(text) else {
            return;
        };
        // A label containing a code span or inline HTML is exempt (markdownlint skips
        // labelText tokens whose children include codeText/htmlText).
        if label.contains('`') || label.contains('<') {
            return;
        }
        let normalized = normalize_link_text(label);
        if self.prohibited.contains(&normalized) {
            let label_start = node.span().start as usize + 1; // just past the opening `[`
            cx.report(
                tzlint_ast::Span::new(label_start as u32, (label_start + label.len()) as u32),
                format!("Link text \"{label}\" should be descriptive."),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn descriptive_text_passes() {
        let input = "[see the docs](https://e.x) [README](https://e.x)\n";
        assert!(diagnose(&DescriptiveLinkText::new(), input).is_empty());
    }

    #[test]
    fn prohibited_texts_flagged() {
        let input = "[here](https://e.x) [click here](https://e.x) [link](https://e.x) [more](https://e.x)\n";
        assert_eq!(diagnose(&DescriptiveLinkText::new(), input).len(), 4);
    }

    #[test]
    fn normalization_matches() {
        // Case, punctuation and whitespace are all normalized away.
        let input = "[Click HERE!](https://e.x) [click-here](https://e.x) [here](https://e.x)\n";
        assert_eq!(diagnose(&DescriptiveLinkText::new(), input).len(), 3);
    }

    #[test]
    fn code_and_html_in_label_exempt() {
        let input = "[`here`](https://e.x) [<span>here</span>](https://e.x)\n";
        assert!(diagnose(&DescriptiveLinkText::new(), input).is_empty());
    }

    #[test]
    fn emphasis_markers_do_not_hide_the_text() {
        // markdownlint's label text covers the raw label, so `*here*` normalizes to `here`.
        let input = "[**here**](https://e.x)\n";
        assert_eq!(diagnose(&DescriptiveLinkText::new(), input).len(), 1);
        // The full label normalizes as one unit, so a longer phrase stays descriptive.
        let input2 = "[see **here**](https://e.x)\n";
        assert!(diagnose(&DescriptiveLinkText::new(), input2).is_empty());
    }

    #[test]
    fn reference_links_are_checked() {
        let input = "[here][r]\n\n[r]: https://e.x\n";
        assert_eq!(diagnose(&DescriptiveLinkText::new(), input).len(), 1);
    }

    #[test]
    fn autolinks_and_images_are_skipped() {
        let input = "<https://e.x> ![here](img.png)\n";
        assert!(diagnose(&DescriptiveLinkText::new(), input).is_empty());
    }

    #[test]
    fn undefined_references_are_skipped() {
        let input = "[here][undefined]\n";
        assert!(diagnose(&DescriptiveLinkText::new(), input).is_empty());
    }

    #[test]
    fn custom_prohibited_texts() {
        let rule = DescriptiveLinkText::from_options(
            &serde_json::json!({ "prohibited_texts": ["click"] }),
        );
        let input = "[click](https://e.x) [here](https://e.x)\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }

    #[test]
    fn nested_brackets_are_part_of_the_label() {
        let rule = DescriptiveLinkText::from_options(
            &serde_json::json!({ "prohibited_texts": ["here details"] }),
        );
        assert!(diagnose(&rule, "[here [details] documentation](https://e.x)\n").is_empty());
        assert_eq!(diagnose(&rule, "[here details](https://e.x)\n").len(), 1);
    }

    #[test]
    fn empty_prohibited_list_disables_rule() {
        let rule =
            DescriptiveLinkText::from_options(&serde_json::json!({ "prohibited_texts": [] }));
        let input = "[here](https://e.x)\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
