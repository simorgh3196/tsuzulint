//! `headings-space` (MD022) — flag headings not surrounded by blank lines.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, nodes_of_kind};

/// The rule id.
pub const ID: &str = "headings-space";

/// Flags headings that lack the configured number of blank lines above and/or below.
pub struct HeadingsSpace {
    meta: RuleMeta,
    /// Required blank lines above (`-1` = any number).
    lines_above: i32,
    /// Required blank lines below (`-1` = any number).
    lines_below: i32,
}

impl HeadingsSpace {
    /// Construct the rule with default options (1 blank line above and below).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`lines_above`, `lines_below`).
    pub fn from_options(options: &Value) -> Self {
        let lines_above = options
            .get("lines_above")
            .and_then(Value::as_i64)
            .unwrap_or(1) as i32;
        let lines_below = options
            .get("lines_below")
            .and_then(Value::as_i64)
            .unwrap_or(1) as i32;
        HeadingsSpace {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            lines_above,
            lines_below,
        }
    }
}

impl Default for HeadingsSpace {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HeadingsSpace {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::new(text);
        for heading in nodes_of_kind(root, NodeKind::HEADING) {
            let start_line = map.line_of(heading.span().start);
            let end_line = map.line_of(heading.span().end.saturating_sub(1));
            // Count consecutive blank lines directly above the heading. The region before the
            // first line of the document counts as blank (a heading at the document start is
            // exempt), matching markdownlint's out-of-range handling.
            if self.lines_above >= 0 {
                let mut actual_above = 0usize;
                for i in 0..self.lines_above as usize {
                    match start_line.checked_sub(1 + i) {
                        Some(l) if map.is_blank(l) => actual_above += 1,
                        Some(_) => break,
                        None => actual_above += 1,
                    }
                }
                if actual_above < self.lines_above as usize {
                    cx.report(
                        heading.span(),
                        format!(
                            "Expected: {} blank line(s) above heading; Actual: {actual_above}.",
                            self.lines_above
                        ),
                    );
                }
            }
            // Count consecutive blank lines directly below the heading; beyond the end of the
            // document counts as blank (a heading at the document end is exempt).
            if self.lines_below >= 0 {
                let mut actual_below = 0usize;
                for i in 0..self.lines_below as usize {
                    let line = end_line + 1 + i;
                    if line >= map.count() || map.is_blank(line) {
                        actual_below += 1;
                    } else {
                        break;
                    }
                }
                if actual_below < self.lines_below as usize {
                    cx.report(
                        heading.span(),
                        format!(
                            "Expected: {} blank line(s) below heading; Actual: {actual_below}.",
                            self.lines_below
                        ),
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
    fn blank_lines_around_heading_pass() {
        let input = "# H\n\nbody\n\n## H2\n";
        assert!(diagnose(&HeadingsSpace::new(), input).is_empty());
    }

    #[test]
    fn missing_blank_below_flagged() {
        let input = "# H\nbody\n";
        let diags = diagnose(&HeadingsSpace::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("below"));
    }

    #[test]
    fn missing_blank_above_flagged() {
        let input = "body\n# H\n";
        let diags = diagnose(&HeadingsSpace::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("above"));
    }

    #[test]
    fn document_start_and_end_are_exempt() {
        let input = "# H\nbody\n";
        // First heading at document start: only the below side is flagged.
        let diags = diagnose(&HeadingsSpace::new(), input);
        assert_eq!(
            diags.iter().filter(|d| d.message.contains("above")).count(),
            0
        );
    }

    #[test]
    fn blockquote_marker_only_lines_count_as_blank() {
        let input = "> intro\n>\n> # Heading\n>\n> body\n";
        assert!(diagnose(&HeadingsSpace::new(), input).is_empty());
    }

    #[test]
    fn zero_lines_disables_the_check() {
        let rule = HeadingsSpace::from_options(&serde_json::json!({ "lines_above": 0 }));
        let input = "body\n# H\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
