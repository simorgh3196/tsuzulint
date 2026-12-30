//! `no-trailing-punctuation` (MD026) — flag headings ending in punctuation.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{heading_inner_text, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "no-trailing-punctuation";

/// Default punctuation: ASCII sentence enders plus their full-width forms (question mark is
/// allowed by default).
const DEFAULT_PUNCTUATION: &str = ".,;:!。，；：！";

/// Whether `s` ends with an HTML entity `&(?:[a-zA-Z][a-zA-Z\d]*|#\d+|#x[0-9a-fA-F]+);$`
/// (the regex is unanchored at the start, so the last `&` begins the candidate suffix).
fn ends_with_html_entity(s: &str) -> bool {
    let Some(amp) = s.rfind('&') else {
        return false;
    };
    let Some(body) = s[amp + 1..].strip_suffix(';') else {
        return false;
    };
    if let Some(num) = body.strip_prefix('#') {
        if let Some(hex) = num.strip_prefix('x') {
            !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
        }
    } else {
        let mut bytes = body.bytes();
        match bytes.next() {
            Some(first) if first.is_ascii_alphabetic() => bytes.all(|b| b.is_ascii_alphanumeric()),
            _ => false,
        }
    }
}

/// Whether `s` ends with an emoji shortcode `:[a-zA-Z\d_-]+:$` (unanchored at the start).
fn ends_with_emoji_shortcode(s: &str) -> bool {
    let Some(body) = s.strip_suffix(':') else {
        return false;
    };
    let Some(open) = body.rfind(':') else {
        return false;
    };
    let inner = &body[open + 1..];
    !inner.is_empty()
        && inner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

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
        for heading in nodes_of_kind_cx(root, NodeKind::HEADING, cx) {
            let inner = heading_inner_text(heading.text());
            if ends_with_punctuation(&inner)
                && !ends_with_html_entity(&inner)
                && !ends_with_emoji_shortcode(&inner)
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
    fn entity_and_shortcode_helpers_match_regex_semantics() {
        assert!(ends_with_html_entity("foo&copy;"));
        assert!(ends_with_html_entity("&#123;"));
        assert!(ends_with_html_entity("&#x1aF;"));
        assert!(!ends_with_html_entity("&;"));
        assert!(!ends_with_html_entity("&copy"));
        assert!(!ends_with_html_entity("&#x;"));
        assert!(ends_with_emoji_shortcode("hello:smile:"));
        assert!(ends_with_emoji_shortcode("a:b-c_d:"));
        assert!(!ends_with_emoji_shortcode("::"));
        assert!(!ends_with_emoji_shortcode(":smile"));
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
