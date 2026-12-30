//! `required-headings` (MD043) — flag documents whose heading structure does not match the
//! configured required list (with `*` = zero or more, `+` = one or more, `?` = exactly one
//! unspecified heading).

use serde_json::Value;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{heading_inner_text, heading_level, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "required-headings";

/// Flags documents whose headings do not follow the configured structure.
pub struct RequiredHeadings {
    meta: RuleMeta,
    required: Vec<String>,
    match_case: bool,
}

impl RequiredHeadings {
    /// Construct the rule with default options (no required list → no-op).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`headings`, `match_case`).
    pub fn from_options(options: &Value) -> Self {
        let required = options
            .get("headings")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let match_case = options
            .get("match_case")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        RequiredHeadings {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            required,
            match_case,
        }
    }
}

impl Default for RequiredHeadings {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for RequiredHeadings {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        if self.required.is_empty() {
            return;
        }
        let normalize = |s: &str| -> String {
            if self.match_case {
                s.to_string()
            } else {
                s.to_lowercase()
            }
        };
        let headings: Vec<(u32, String)> = nodes_of_kind_cx(root, NodeKind::HEADING, cx)
            .filter_map(|h| {
                heading_level(h.text()).map(|level| (level, heading_inner_text(h.text())))
            })
            .collect();

        // Port of markdownlint's MD043 matcher: walk the required list with a cursor `i`, where
        // `*` consumes zero-or-more headings before the next literal, `+` one-or-more, and `?`
        // exactly one unspecified heading.
        let mut i = 0usize;
        let mut match_any = false;
        let mut has_error = false;

        let take = |cursor: &mut usize| -> String {
            let value = self
                .required
                .get(*cursor)
                .cloned()
                .unwrap_or_else(|| "[None]".to_string());
            *cursor += 1;
            value
        };

        let mut heading_idx = 0usize;
        while heading_idx < headings.len() && !has_error {
            let Some((level, text)) = headings.get(heading_idx) else {
                break;
            };
            let actual = format!("{} {}", "#".repeat(*level as usize), text);
            let expected = take(&mut i);
            if expected == "*" {
                // When the next element is itself an operator, `*` matches zero headings:
                // reprocess this heading against that operator instead of comparing it to a
                // literal operator string.
                if matches!(
                    self.required.get(i).map(String::as_str),
                    Some("*" | "+" | "?")
                ) {
                    continue;
                }
                let next = take(&mut i);
                if normalize(&next) != normalize(&actual) {
                    match_any = true;
                    i -= 1;
                }
            } else if expected == "+" {
                match_any = true;
            } else if expected == "?" {
                // Allow the current heading, match the next.
            } else if normalize(&expected) == normalize(&actual) {
                match_any = false;
            } else if match_any {
                i -= 1;
            } else {
                has_error = true;
                cx.report(
                    Span::new(0, 0),
                    format!("Expected: {expected}; Actual: {actual}"),
                );
            }
            heading_idx += 1;
        }

        if has_error {
            return;
        }
        let extra = self.required.len().saturating_sub(i);
        let remaining = self.required.get(i).map(String::as_str).unwrap_or("");
        let all_star = self.required.iter().all(|h| h == "*");
        // Any number of trailing `*`s match zero headings, so a remainder of only `*`s is
        // satisfied; a leftover literal, `+`, or `?` is still missing.
        let remaining_all_star = self
            .required
            .get(i.min(self.required.len())..)
            .unwrap_or_default()
            .iter()
            .all(|h| h == "*");
        if extra > 0 && !remaining_all_star && (!headings.is_empty() || !all_star) {
            let span = if let Some(node) = nodes_of_kind_cx(root, NodeKind::HEADING, cx).last() {
                node.span()
            } else {
                let len = root.text().len() as u32;
                Span::new(len, len)
            };
            cx.report(span, format!("Missing required heading: \"{remaining}\"."));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    fn rule(headings: &[&str]) -> RequiredHeadings {
        RequiredHeadings::from_options(&serde_json::json!({ "headings": headings }))
    }

    #[test]
    fn exact_structure_passes() {
        let input = "# Heading\n\n## Item\n\n### Detail\n";
        assert!(diagnose(&rule(&["# Heading", "## Item", "### Detail"]), input).is_empty());
    }

    #[test]
    fn missing_heading_flagged() {
        let input = "# Heading\n\n## Item\n";
        let diags = diagnose(&rule(&["# Heading", "## Item", "### Detail"]), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Missing required heading"));
    }

    #[test]
    fn wrong_heading_flagged() {
        let input = "# Wrong\n";
        let diags = diagnose(&rule(&["# Heading"]), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Expected: # Heading"));
    }

    #[test]
    fn star_allows_extra_headings() {
        let input = "# Heading\n\n## A\n\n## B\n\n## Item\n";
        assert!(diagnose(&rule(&["# Heading", "*", "## Item"]), input).is_empty());
    }

    #[test]
    fn question_marks_exactly_one_unspecified() {
        let input = "# Project Name\n\n## Description\n\n## Examples\n";
        assert!(diagnose(&rule(&["?", "## Description", "## Examples"]), input).is_empty());
        // Two unspecified headings before the literal → error.
        let bad = "# A\n\n## B\n\n## Description\n";
        let diags = diagnose(&rule(&["?", "## Description"]), bad);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn star_before_question_marks_zero_headings() {
        assert!(diagnose(&rule(&["*", "?"]), "# A\n").is_empty());
        assert!(diagnose(&rule(&["*", "?", "## B"]), "# A\n\n## B\n").is_empty());
    }

    #[test]
    fn trailing_multiple_stars_match_empty() {
        assert!(diagnose(&rule(&["# A", "*", "*"]), "# A\n").is_empty());
    }

    #[test]
    fn multiline_setext_matches_joined_text() {
        assert!(diagnose(&rule(&["# Alpha Beta"]), "Alpha\nBeta\n==========\n").is_empty());
    }

    #[test]
    fn case_insensitive_by_default() {
        let input = "# heading\n";
        assert!(diagnose(&rule(&["# Heading"]), input).is_empty());
    }

    #[test]
    fn no_required_list_is_a_noop() {
        assert!(diagnose(&RequiredHeadings::new(), "# Anything\n").is_empty());
    }
}
