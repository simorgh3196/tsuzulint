//! `table-column-count` (MD056) — flag tables with inconsistent column counts across rows.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "table-column-count";

/// Flags tables where rows have different column counts.
pub struct TableColumnCount {
    meta: RuleMeta,
}

impl TableColumnCount {
    /// Construct the rule.
    pub fn new() -> Self {
        TableColumnCount {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TABLE])
                .for_language(Lang::JA),
        }
    }
}

impl Default for TableColumnCount {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for TableColumnCount {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, table: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut expected_cols: Option<usize> = None;

        for row in table.children() {
            if row.kind() == NodeKind::TABLE_ROW {
                let cell_count = row
                    .children()
                    .filter(|c| c.kind() == NodeKind::TABLE_CELL)
                    .count();
                match expected_cols {
                    None => {
                        expected_cols = Some(cell_count);
                    }
                    Some(expected) => {
                        if cell_count != expected {
                            cx.report(
                                row.span(),
                                format!(
                                    "Table row has {} column(s); expected {} column(s).",
                                    cell_count, expected
                                ),
                            );
                        }
                    }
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
    fn consistent_table_passes() {
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        assert!(diagnose(&TableColumnCount::new(), input).is_empty());
    }

    #[test]
    fn inconsistent_table_flagged() {
        let input = "| a | b |\n| - | - |\n| 1 |\n";
        let diags = diagnose(&TableColumnCount::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("expected 2"));
    }
}
