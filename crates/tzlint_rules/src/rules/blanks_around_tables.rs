//! `blanks-around-tables` (MD058) — flag tables not surrounded by blank lines.
//!
//! Mirrors markdownlint: a table must be preceded by a blank line (the line above its first
//! row) and followed by one (the line below its last row). Tables at the very start or end of
//! the document are exempt, because markdownlint treats the out-of-range line as blank.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, nodes_of_kind};

/// The rule id.
pub const ID: &str = "blanks-around-tables";

/// Flags tables not preceded and/or followed by a blank line.
pub struct BlanksAroundTables {
    meta: RuleMeta,
}

impl BlanksAroundTables {
    /// Construct the rule.
    pub fn new() -> Self {
        BlanksAroundTables {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for BlanksAroundTables {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for BlanksAroundTables {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::new(text);
        for table in nodes_of_kind(root, NodeKind::TABLE) {
            let start_line = map.line_of(table.span().start);
            if start_line > 0 && !map.is_blank(start_line - 1) {
                cx.report(table.span(), "Table should be preceded by a blank line.");
            }
            // markdownlint's parser absorbs a plain line after the table as a (lazy) body
            // row, so the table's span already extends to it — the line to check is the one
            // after that.
            let end_line = map.line_of(table.span().end.saturating_sub(1));
            let below = end_line + 1;
            if below < map.count() && !map.is_blank(below) {
                cx.report(table.span(), "Table should be followed by a blank line.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn blank_lines_around_table_pass() {
        let input = "text\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\nmore\n";
        assert!(diagnose(&BlanksAroundTables::new(), input).is_empty());
    }

    #[test]
    fn table_directly_after_text_flagged() {
        let input = "text\n| a | b |\n| - | - |\n| 1 | 2 |\n";
        let diags = diagnose(&BlanksAroundTables::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("preceded"));
    }

    #[test]
    fn plain_text_after_table_is_absorbed() {
        // markdownlint's parser absorbs a plain (non-block) line after a table as a lazy
        // body row, so the table visually ends at that line — no "followed" violation.
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\ntext\n";
        assert!(diagnose(&BlanksAroundTables::new(), input).is_empty());
    }

    #[test]
    fn block_after_table_flagged() {
        // A heading interrupts the table, so the line after its last row is not blank.
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\n# h\n";
        let diags = diagnose(&BlanksAroundTables::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("followed"));
    }

    #[test]
    fn both_sides_flagged() {
        let input = "text\n| a | b |\n| - | - |\n| 1 | 2 |\n# h\n";
        let diags = diagnose(&BlanksAroundTables::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn document_start_and_end_are_exempt() {
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        assert!(diagnose(&BlanksAroundTables::new(), input).is_empty());
    }

    #[test]
    fn each_table_is_checked_independently() {
        let input = "| a |\n| - |\n| 1 |\n# h\n| a |\n| - |\n| 2 |\n";
        // The first table is not followed by a blank line; the second is not preceded by one.
        let diags = diagnose(&BlanksAroundTables::new(), input);
        assert_eq!(diags.len(), 2);
    }
}
