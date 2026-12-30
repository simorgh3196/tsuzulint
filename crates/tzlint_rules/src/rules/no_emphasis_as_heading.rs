//! `no-emphasis-as-heading` (MD036) — flag single-line paragraphs consisting entirely of
//! emphasized text (emphasis used instead of a heading).

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind_cx;

/// The rule id.
pub const ID: &str = "no-emphasis-as-heading";

/// Default punctuation that exempts a paragraph from this rule.
const DEFAULT_PUNCTUATION: &str = ".,;:!?。，；：！？";

/// Flags top-level single-line paragraphs made up entirely of one emphasized run.
pub struct NoEmphasisAsHeading {
    meta: RuleMeta,
    punctuation: String,
}

impl NoEmphasisAsHeading {
    /// Construct the rule with default options.
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`punctuation`).
    pub fn from_options(options: &Value) -> Self {
        let punctuation = options
            .get("punctuation")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PUNCTUATION)
            .to_string();
        NoEmphasisAsHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            punctuation,
        }
    }
}

impl Default for NoEmphasisAsHeading {
    fn default() -> Self {
        Self::new()
    }
}

/// The raw inner text of an emphasis/strong run (`**bold**` → `bold`), or `None`.
fn emphasis_inner(text: &str) -> Option<&str> {
    let marker_len = if text.starts_with("**") || text.starts_with("__") {
        2
    } else if text.starts_with('*') || text.starts_with('_') {
        1
    } else {
        return None;
    };
    let inner = text.get(marker_len..)?;
    let inner = inner.strip_suffix(&text[..marker_len])?;
    Some(inner)
}

impl Rule for NoEmphasisAsHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        // An empty `punctuation` set exempts nothing (`contains` is always false) but must
        // not disable the rule.
        for paragraph in nodes_of_kind_cx(root, NodeKind::PARAGRAPH, cx) {
            // Top-level paragraphs only.
            if paragraph
                .parent()
                .is_some_and(|p| p.kind() != NodeKind::ROOT)
            {
                continue;
            }
            // Single-line paragraphs only.
            if paragraph.text().contains('\n') {
                continue;
            }
            // Exactly one meaningful child: not HTML, not whitespace-only text.
            let mut meaningful = paragraph.children().filter(|child| match child.kind() {
                NodeKind::HTML => false,
                NodeKind::TEXT => !child.text().trim().is_empty(),
                _ => true,
            });
            let Some(single) = meaningful.next() else {
                continue;
            };
            if meaningful.next().is_some() {
                continue;
            }
            if !matches!(single.kind(), NodeKind::EMPHASIS | NodeKind::STRONG) {
                continue;
            }
            let Some(inner) = emphasis_inner(single.text()) else {
                continue;
            };
            let inner = inner.trim();
            if inner.is_empty() {
                continue;
            }
            let ends_with_punctuation = inner
                .chars()
                .next_back()
                .is_some_and(|c| self.punctuation.contains(c));
            if !ends_with_punctuation {
                cx.report(paragraph.span(), "Emphasis used instead of a heading.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn emphasis_only_paragraph_flagged() {
        let input = "**My document**\n\nLorem ipsum.\n";
        let diags = diagnose(&NoEmphasisAsHeading::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn underscore_emphasis_flagged() {
        let input = "_Another section_\n";
        let diags = diagnose(&NoEmphasisAsHeading::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn emphasis_within_text_passes() {
        let input = "Some **bold** text.\n";
        assert!(diagnose(&NoEmphasisAsHeading::new(), input).is_empty());
    }

    #[test]
    fn emphasis_ending_in_punctuation_passes() {
        let input = "**Section.**\n";
        assert!(diagnose(&NoEmphasisAsHeading::new(), input).is_empty());
    }

    #[test]
    fn empty_punctuation_still_checks() {
        let rule = NoEmphasisAsHeading::from_options(&serde_json::json!({ "punctuation": "" }));
        assert_eq!(diagnose(&rule, "**Heading**\n").len(), 1);
        assert_eq!(diagnose(&rule, "**Section.**\n").len(), 1);
    }

    #[test]
    fn emphasis_in_blockquote_passes() {
        let input = "> **Quoted section**\n";
        assert!(diagnose(&NoEmphasisAsHeading::new(), input).is_empty());
    }
}
