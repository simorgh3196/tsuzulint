//! `line-length` (MD013) — flag lines longer than the configured maximum.

use serde_json::Value;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, nodes_in_document_order, nodes_of_kind};

/// The rule id.
pub const ID: &str = "line-length";

/// Flags lines exceeding the configured length (with per-context overrides and the long-word
/// exception unless `strict`).
pub struct LineLength {
    meta: RuleMeta,
    line_length: usize,
    heading_line_length: usize,
    code_block_line_length: usize,
    strict: bool,
    stern: bool,
    code_blocks: bool,
    tables: bool,
    headings: bool,
}

impl LineLength {
    /// Construct the rule with default options (80 characters).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options.
    pub fn from_options(options: &Value) -> Self {
        let num = |key: &str, default: usize| {
            options
                .get(key)
                .and_then(Value::as_u64)
                .unwrap_or(default as u64) as usize
        };
        let bool =
            |key: &str, default: bool| options.get(key).and_then(Value::as_bool).unwrap_or(default);
        let line_length = num("line_length", 80);
        LineLength {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            heading_line_length: num("heading_line_length", line_length),
            code_block_line_length: num("code_block_line_length", line_length),
            strict: bool("strict", false),
            stern: bool("stern", false),
            code_blocks: bool("code_blocks", true),
            tables: bool("tables", true),
            headings: bool("headings", true),
            line_length,
        }
    }
}

impl Default for LineLength {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for LineLength {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::new(text);
        let nodes = nodes_in_document_order(root);

        // Collect line ranges for headings, code blocks and tables.
        let mut heading_lines = vec![false; map.count()];
        let mut code_lines = vec![false; map.count()];
        let mut table_lines = vec![false; map.count()];
        for node in &nodes {
            match node.kind() {
                NodeKind::HEADING => mark_lines(&map, *node, &mut heading_lines),
                NodeKind::CODE => mark_lines(&map, *node, &mut code_lines),
                NodeKind::TABLE => mark_lines(&map, *node, &mut table_lines),
                _ => {}
            }
        }

        // Lines whose only content is a link/image (possibly with emphasis) are exempt: they
        // cannot be wrapped without breaking the URL.
        let mut link_only_lines = vec![false; map.count()];
        for paragraph in nodes_of_kind(root, NodeKind::PARAGRAPH) {
            let children: Vec<NodeRef> = paragraph.children().collect();
            let all_linkish = !children.is_empty()
                && children.iter().all(|c| {
                    matches!(
                        c.kind(),
                        NodeKind::LINK | NodeKind::IMAGE | NodeKind::EMPHASIS | NodeKind::STRONG
                    ) || (c.kind() == NodeKind::TEXT && c.text().trim().is_empty())
                });
            if all_linkish {
                mark_lines(&map, paragraph, &mut link_only_lines);
            }
        }

        // Link/image reference definition lines are always exempt.
        let mut definition_lines = vec![false; map.count()];
        for node in &nodes {
            if node.kind() == NodeKind::DEFINITION {
                mark_lines(&map, *node, &mut definition_lines);
            }
        }

        for line_idx in 0..map.count() {
            let line = map.line(line_idx);
            let len = line.len();
            let in_code = code_lines[line_idx];
            let is_heading = heading_lines[line_idx];
            let max_length = if in_code {
                self.code_block_line_length
            } else if is_heading {
                self.heading_line_length
            } else {
                self.line_length
            };
            if max_length == 0 {
                continue;
            }
            if !self.code_blocks && in_code {
                continue;
            }
            if !self.tables && table_lines[line_idx] {
                continue;
            }
            if !self.headings && is_heading {
                continue;
            }
            if definition_lines[line_idx] {
                continue;
            }
            let link_only = link_only_lines[line_idx];
            if self.strict {
                // No exceptions other than definitions.
            } else if self.stern && is_not_wrappable(line) {
                continue;
            } else if link_only {
                continue;
            }
            // Unless strict/stern, a trailing run of non-whitespace that starts within the limit
            // is allowed (e.g. a long URL).
            let effective_len = if self.strict || self.stern {
                len
            } else {
                let trailing_word = line
                    .bytes()
                    .rev()
                    .take_while(|b| !b.is_ascii_whitespace())
                    .count();
                len - trailing_word + 1
            };
            if effective_len > max_length {
                let start = map.line_start(line_idx) as u32;
                cx.report(
                    Span::new(start, start + line.len() as u32),
                    format!("Line length {len} exceeds the maximum {max_length}."),
                );
            }
        }
    }
}

fn mark_lines(map: &LineMap<'_>, node: NodeRef<'_>, set: &mut [bool]) {
    let start = map.line_of(node.span().start);
    let end = map.line_of(node.span().end.saturating_sub(1));
    for line in start..=end.min(set.len().saturating_sub(1)) {
        set[line] = true;
    }
}

/// A line that cannot be wrapped (a heading-marker prefix and a single word, or no whitespace at
/// all) — `^(?:[#>\s]*\s)?\S*$`; `stern` mode skips it.
fn is_not_wrappable(line: &str) -> bool {
    let trimmed = line.trim();
    let first_word_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    trimmed[first_word_end..]
        .chars()
        .all(|c| !c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    fn long_line(len: usize) -> String {
        format!("{}\n", "a".repeat(len))
    }

    #[test]
    fn under_limit_passes() {
        assert!(diagnose(&LineLength::new(), &long_line(80)).is_empty());
    }

    #[test]
    fn over_limit_flagged() {
        // 80 chars past the last space: the trailing word is only 4 chars, so the wrap point
        // itself is over the limit (a pure 81-char run is exempt via the trailing-word rule).
        let input = format!("{} {}\n", "a".repeat(80), "b".repeat(4));
        let diags = diagnose(&LineLength::new(), &input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn long_word_within_limit_exception() {
        // 90 chars but no whitespace beyond the limit → exempt unless strict.
        assert!(diagnose(&LineLength::new(), &long_line(90)).is_empty());
        let rule = LineLength::from_options(&serde_json::json!({ "strict": true }));
        assert_eq!(diagnose(&rule, &long_line(90)).len(), 1);
    }

    #[test]
    fn heading_limit_applies() {
        let rule = LineLength::from_options(&serde_json::json!({ "heading_line_length": 10 }));
        let input = "# aaaaaaaaaa b\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
        let rule = LineLength::from_options(&serde_json::json!({ "headings": false }));
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn definition_lines_are_exempt() {
        let input = format!("[r]: {}\n", "u".repeat(100));
        assert!(diagnose(&LineLength::new(), &input).is_empty());
    }

    #[test]
    fn link_only_lines_are_exempt() {
        let input = format!("[text](https://example.com/{})\n", "u".repeat(100));
        assert!(diagnose(&LineLength::new(), &input).is_empty());
    }

    #[test]
    fn code_block_limit_applies() {
        let rule = LineLength::from_options(&serde_json::json!({ "code_block_line_length": 10 }));
        let input = "```\naaaaaaaaaaaa b\n```\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
        let rule = LineLength::from_options(&serde_json::json!({ "code_blocks": false }));
        assert!(diagnose(&rule, input).is_empty());
    }
}
