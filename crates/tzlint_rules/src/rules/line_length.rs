//! `line-length` (MD013) — flag lines longer than the configured maximum.

use serde_json::Value;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, code_lines_cx, nodes_in_document_order_cx};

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
        let map = LineMap::from_context(root, cx);
        let code_lines = code_lines_cx(root, &map, cx);

        // Collect line ranges for headings, tables, definitions and link-only paragraphs in
        // one pass over the shared document order.
        let mut heading_lines = vec![false; map.count()];
        let mut table_lines = vec![false; map.count()];
        let mut link_only_lines = vec![false; map.count()];
        let mut definition_lines = vec![false; map.count()];
        for node in nodes_in_document_order_cx(root, cx) {
            match node.kind() {
                NodeKind::HEADING => mark_lines(&map, node, &mut heading_lines),
                NodeKind::TABLE => mark_lines(&map, node, &mut table_lines),
                NodeKind::DEFINITION => mark_lines(&map, node, &mut definition_lines),
                NodeKind::PARAGRAPH => {
                    // Lines whose only content is a link/image (possibly wrapped in
                    // emphasis/strong that itself contains only links/images) are exempt: they
                    // cannot be wrapped without breaking the URL. Plain emphasized prose is not
                    // exempt.
                    let children: Vec<NodeRef> = node.children().collect();
                    let all_linkish =
                        !children.is_empty() && children.iter().all(|c| is_linkish(*c));
                    if all_linkish {
                        mark_lines(&map, node, &mut link_only_lines);
                    }
                }
                _ => {}
            }
        }

        for line_idx in 0..map.count() {
            let line = map.line(line_idx);
            // Lengths are character counts (like markdownlint); spans stay byte-based.
            let len = line.chars().count();
            let in_code = code_lines.get(line_idx).copied().unwrap_or(false);
            let is_heading = heading_lines.get(line_idx).copied().unwrap_or(false);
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
            if !self.tables && table_lines.get(line_idx).copied().unwrap_or(false) {
                continue;
            }
            if !self.headings && is_heading {
                continue;
            }
            if definition_lines.get(line_idx).copied().unwrap_or(false) {
                continue;
            }
            let link_only = link_only_lines.get(line_idx).copied().unwrap_or(false);
            if self.strict {
                // No exceptions other than definitions.
            } else if (self.stern && is_not_wrappable(line)) || link_only {
                continue;
            }
            // A line at or under the limit never reports, whatever the trailing-word
            // exception computes (it would otherwise add one past a trailing space).
            if len <= max_length {
                continue;
            }
            // Unless strict/stern, a trailing run of non-whitespace that starts within the limit
            // is allowed (e.g. a long URL).
            let effective_len = if self.strict || self.stern {
                len
            } else {
                let trailing_word = line
                    .chars()
                    .rev()
                    .take_while(|c| !c.is_whitespace())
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
        if let Some(slot) = set.get_mut(line) {
            *slot = true;
        }
    }
}

/// A line that cannot be wrapped (a heading-marker prefix and a single word, or no whitespace at
/// all) — `^(?:[#>\s]*\s)?\S*$`; `stern` mode skips it.
/// Whether `node` consists solely of links/images (possibly inside emphasis/strong) and
/// whitespace-only text. Cycle-safe.
fn is_linkish(node: NodeRef<'_>) -> bool {
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if !seen.insert(current.id().0) {
            continue;
        }
        match current.kind() {
            NodeKind::LINK | NodeKind::IMAGE => {}
            NodeKind::EMPHASIS | NodeKind::STRONG => {
                let children: Vec<NodeRef> = current.children().collect();
                if children.is_empty() {
                    return false;
                }
                stack.extend(children);
            }
            NodeKind::TEXT => {
                if !current.text().trim().is_empty() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn is_not_wrappable(line: &str) -> bool {
    // Drop the `[#> ]` prefix (and its separating whitespace) before testing for a single
    // remaining word, so `# word` counts as one word.
    let rest = line.trim_start_matches(['#', '>', ' ', '\t']);
    !rest.trim().is_empty() && rest.chars().all(|c| !c.is_whitespace())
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
    fn emphasis_without_link_is_not_exempt() {
        let input = format!("*{}", "word ".repeat(20)) + "end*\n";
        assert_eq!(diagnose(&LineLength::new(), &input).len(), 1);
        let input = format!("**{}", "word ".repeat(20)) + "end**\n";
        assert_eq!(diagnose(&LineLength::new(), &input).len(), 1);
    }

    #[test]
    fn link_inside_emphasis_is_exempt() {
        let input = format!("*[text](https://example.com/{})*\n", "u".repeat(100));
        assert!(diagnose(&LineLength::new(), &input).is_empty());
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        let input = format!("{}終\n", "あ ".repeat(21));
        assert!(diagnose(&LineLength::new(), &input).is_empty());
        let rule = LineLength::from_options(&serde_json::json!({ "strict": true }));
        let input = format!("{}終\n", "あ ".repeat(41));
        let diags = diagnose(&rule, &input);
        assert_eq!(diags.len(), 1);
        assert!(
            diags[0].message.contains("Line length 83"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn at_limit_with_trailing_space_passes() {
        let input = format!("{} \n", "a".repeat(79));
        assert!(diagnose(&LineLength::new(), &input).is_empty());
    }

    #[test]
    fn stern_allows_single_word_heading() {
        let rule = LineLength::from_options(&serde_json::json!({ "stern": true }));
        let input = format!("# {}\n", "a".repeat(90));
        assert!(diagnose(&rule, &input).is_empty());
        let wrappable = format!("{}end\n", "word ".repeat(20));
        assert_eq!(diagnose(&rule, &wrappable).len(), 1);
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
