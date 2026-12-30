//! `table-pipe-style` (MD055) — flag tables whose leading/trailing pipes are inconsistent.
//!
//! Mirrors markdownlint: every row (including the delimiter row, which the AST drops but the
//! source text keeps) is classified as `leading_and_trailing`, `leading_only`,
//! `trailing_only` or `no_leading_or_trailing`; `consistent` (default) adopts the first
//! row's style and flags every deviation. Note the underlying parser only recognizes tables
//! whose rows begin with a pipe, so `no_leading_or_trailing` tables cannot occur — the
//! corresponding style still works as a configuration target.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{nodes_of_kind_cx, strip_container_prefix};

/// The rule id.
pub const ID: &str = "table-pipe-style";

/// Flags table rows whose pipe layout does not match the configured (or first) style.
pub struct TablePipeStyle {
    meta: RuleMeta,
    style: String,
}

impl TablePipeStyle {
    /// Construct the rule with default options (`style: \"consistent\"`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`style`).
    pub fn from_options(options: &Value) -> Self {
        let style = options
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("consistent")
            .to_string();
        TablePipeStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            style,
        }
    }
}

impl Default for TablePipeStyle {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether the final `|` of `trimmed` is escaped by an odd run of backslashes (cell content,
/// not a trailing divider).
fn trailing_pipe_is_escaped(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    if bytes.last() != Some(&b'|') {
        return false;
    }
    let mut count = 0usize;
    let mut i = trimmed.len() - 1;
    while i > 0 && bytes.get(i - 1) == Some(&b'\\') {
        count += 1;
        i -= 1;
    }
    count % 2 == 1
}

/// The expected leading/trailing pipe flags for a style name.
fn expected_pipes(style: &str) -> (bool, bool) {
    match style {
        "leading_only" => (true, false),
        "trailing_only" => (false, true),
        "no_leading_or_trailing" => (false, false),
        // "leading_and_trailing" (and anything unknown) requires both pipes.
        _ => (true, true),
    }
}

impl Rule for TablePipeStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut style = self.style.clone();
        let mut expected = expected_pipes(&style);

        for table in nodes_of_kind_cx(root, NodeKind::TABLE, cx) {
            let table_text = table.text();
            let table_start = table.span().start as usize;
            let mut line_offset = 0usize;
            for line in table_text.split('\n') {
                if line.trim().is_empty() {
                    line_offset += line.len() + 1;
                    continue;
                }
                let trimmed = strip_container_prefix(line).trim();
                let leading = trimmed.starts_with('|');
                let trailing = trimmed.ends_with('|') && !trailing_pipe_is_escaped(trimmed);
                let actual_style = match (leading, trailing) {
                    (true, true) => "leading_and_trailing",
                    (true, false) => "leading_only",
                    (false, true) => "trailing_only",
                    (false, false) => "no_leading_or_trailing",
                };
                if style == "consistent" {
                    style = actual_style.to_string();
                    expected = expected_pipes(&style);
                }
                let line_abs_start = table_start + line_offset;
                let line_len = line.len();
                if leading != expected.0 {
                    let detail = if expected.0 {
                        "Missing leading pipe"
                    } else {
                        "Unexpected leading pipe"
                    };
                    cx.report(
                        tzlint_ast::Span::new(line_abs_start as u32, (line_abs_start + 1) as u32),
                        format!("Expected: {style}; Actual: {actual_style}; {detail}"),
                    );
                }
                if trailing != expected.1 {
                    let detail = if expected.1 {
                        "Missing trailing pipe"
                    } else {
                        "Unexpected trailing pipe"
                    };
                    cx.report(
                        tzlint_ast::Span::new(
                            (line_abs_start + line_len - 1) as u32,
                            (line_abs_start + line_len) as u32,
                        ),
                        format!("Expected: {style}; Actual: {actual_style}; {detail}"),
                    );
                }
                line_offset += line.len() + 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn consistent_leading_and_trailing_passes() {
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        assert!(diagnose(&TablePipeStyle::new(), input).is_empty());
    }

    #[test]
    fn missing_trailing_pipe_flagged() {
        let input = "| a | b\n| - | -\n| 1 | 2\n";
        // All rows consistently lack the trailing pipe → consistent style passes.
        assert!(diagnose(&TablePipeStyle::new(), input).is_empty());
    }

    #[test]
    fn mixed_rows_flagged() {
        let input = "| a | b |\n| - | - |\n| 1 | 2\n";
        let diags = diagnose(&TablePipeStyle::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("trailing pipe"));
    }

    #[test]
    fn blockquote_table_passes() {
        let input = "> | a | b |\n> | - | - |\n> | 1 | 2 |\n";
        assert!(diagnose(&TablePipeStyle::new(), input).is_empty());
    }

    #[test]
    fn escaped_trailing_pipe_is_content() {
        let input = "| a | b\n| - | -\n| c | d\\|\n";
        assert!(diagnose(&TablePipeStyle::new(), input).is_empty());
    }

    #[test]
    fn leading_only_style_requires_no_trailing_pipe() {
        let rule = TablePipeStyle::from_options(&serde_json::json!({ "style": "leading_only" }));
        let input = "| a | b\n| - | -\n";
        assert!(diagnose(&rule, input).is_empty());
        let input2 = "| a | b |\n| - | - |\n";
        assert_eq!(diagnose(&rule, input2).len(), 2);
    }
}
