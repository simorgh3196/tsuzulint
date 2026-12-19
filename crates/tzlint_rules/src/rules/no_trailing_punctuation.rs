//! `no-trailing-punctuation` (MD026) — flag headings ending in punctuation.

use regex_lite::Regex;
use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{heading_inner_text, nodes_of_kind};

/// The rule id.
pub const ID: &str = "no-trailing-punctuation";

/// Default punctuation: ASCII sentence enders plus their full-width forms (question mark is
/// allowed by default).
const DEFAULT_PUNCTUATION: &str = ".,;:!。，；：！";

/// Flags headings whose content ends with a configured punctuation character.
pub struct NoTrailingPunctuation {
    meta: RuleMeta,
    punctuation: String,
}

impl NoTrailingPunctuation {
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
        NoTrailingPunctuation {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            punctuation,
        }
    }
}

impl Default for NoTrailingPunctuation {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoTrailingPunctuation {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        if self.punctuation.is_empty() {
            return;
        }
        // The punctuation test is a direct `contains` on the last char, so any configured
        // character (including `[`) is treated literally.
        let ends_with_punctuation = |inner: &str| {
            inner
                .chars()
                .next_back()
                .is_some_and(|c| self.punctuation.contains(c))
        };
        let Ok(entity_re) = Regex::new(r"&(?:[a-zA-Z][a-zA-Z\d]*|#\d+|#x[0-9a-fA-F]+);$") else {
            return;
        };
        let Ok(emoji_re) = Regex::new(r":[a-zA-Z\d_-]+:$") else {
            return;
        };
        for heading in nodes_of_kind(root, NodeKind::HEADING) {
            let inner = heading_inner_text(heading.text());
            if ends_with_punctuation(&inner)
                && !entity_re.is_match(&inner)
                && !emoji_re.is_match(&inner)
            {
                cx.report(
                    heading.span(),
                    format!("Trailing punctuation in heading: \"{inner}\"."),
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
    fn heading_without_punctuation_passes() {
        let input = "# Heading\n";
        assert!(diagnose(&NoTrailingPunctuation::new(), input).is_empty());
    }

    #[test]
    fn trailing_period_flagged() {
        let input = "# This is a heading.\n";
        let diags = diagnose(&NoTrailingPunctuation::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn trailing_question_mark_allowed_by_default() {
        let input = "# Is this a heading?\n";
        assert!(diagnose(&NoTrailingPunctuation::new(), input).is_empty());
    }

    #[test]
    fn html_entity_ending_is_exempt() {
        let input = "# Copyright &copy;\n";
        assert!(diagnose(&NoTrailingPunctuation::new(), input).is_empty());
    }

    #[test]
    fn multiline_setext_uses_last_content_line() {
        assert_eq!(
            diagnose(&NoTrailingPunctuation::new(), "First line\nSecond.\n---\n").len(),
            1
        );
        assert!(diagnose(&NoTrailingPunctuation::new(), "Ends here.\nMore\n---\n").is_empty());
    }

    #[test]
    fn bracket_in_punctuation_set_is_literal() {
        let rule = NoTrailingPunctuation::from_options(&serde_json::json!({ "punctuation": ".[" }));
        assert_eq!(diagnose(&rule, "# Heading.\n").len(), 1);
        assert_eq!(diagnose(&rule, "# Heading[\n").len(), 1);
    }

    #[test]
    fn custom_punctuation_includes_question_mark() {
        let rule = NoTrailingPunctuation::from_options(&serde_json::json!({ "punctuation": "?" }));
        let input = "# Is this a heading?\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
    }
}
