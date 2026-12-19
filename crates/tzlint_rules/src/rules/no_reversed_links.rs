//! `no-reversed-links` (MD011) — flag reversed link syntax `(text)[url]`.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, nodes_in_document_order};

/// The rule id.
pub const ID: &str = "no-reversed-links";

/// Flags `(text)[url]` — a link whose brackets and parentheses are swapped.
pub struct NoReversedLinks {
    meta: RuleMeta,
}

impl NoReversedLinks {
    /// Construct the rule.
    pub fn new() -> Self {
        NoReversedLinks {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoReversedLinks {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a byte offset falls inside the span of one of `nodes` (e.g. inline code).
fn overlaps(nodes: &[NodeRef<'_>], start: usize, end: usize) -> bool {
    nodes.iter().any(|n| {
        let (ns, ne) = (n.span().start as usize, n.span().end as usize);
        start < ne && ns < end
    })
}

impl Rule for NoReversedLinks {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::new(text);
        let nodes = nodes_in_document_order(root);

        // Lines covered by fenced/indented code blocks are skipped.
        let mut code_lines = vec![false; map.count()];
        for node in &nodes {
            if node.kind() == NodeKind::CODE {
                let start = map.line_of(node.span().start);
                let end = map.line_of(node.span().end.saturating_sub(1));
                for line in start..=end.min(code_lines.len().saturating_sub(1)) {
                    code_lines[line] = true;
                }
            }
        }
        // Inline-code spans are skipped.
        let inline_codes: Vec<NodeRef> = nodes
            .iter()
            .copied()
            .filter(|n| n.kind() == NodeKind::INLINE_CODE)
            .collect();

        for (line_idx, line) in text.lines().enumerate() {
            if code_lines[line_idx] {
                continue;
            }
            let line_start = map.line_start(line_idx);
            let mut pos = 0usize;
            while let Some(rel) = line[pos..].find('(') {
                let open = pos + rel;
                let before = open.checked_sub(1).and_then(|i| line.as_bytes().get(i));
                if before == Some(&b'\\') {
                    pos = open + 1;
                    continue;
                }
                // Text between the parens: no nested parens allowed.
                let after_open = &line[open + 1..];
                let Some(close_rel) = after_open.find(')') else {
                    break;
                };
                let text_part = &after_open[..close_rel];
                if text_part.contains('(') || text_part.contains(')') {
                    // Every `(` before the last one shares this same `)` and is rejected
                    // for the same reason; jump straight past the last `(`.
                    pos = text_part
                        .rfind('(')
                        .map_or(open + 1, |last| open + 1 + last);
                    continue;
                }
                // The `)` sits at `open + 1 + close_rel`; the destination starts after it.
                let after_close = open + close_rel + 2;
                let tail = &line[after_close..];
                let Some(bracket) = tail.strip_prefix('[') else {
                    pos = open + 1;
                    continue;
                };
                // Destination: first char not `]`/`^`, then anything but `]`.
                let Some(first) = bracket.chars().next() else {
                    pos = open + 1;
                    continue;
                };
                if matches!(first, ']' | '^') {
                    pos = open + 1;
                    continue;
                }
                let Some(close_bracket) = bracket.find(']') else {
                    break;
                };
                let dest = &bracket[..close_bracket];
                let end = after_close + 1 + close_bracket;
                // The match must not be followed by `(` (`end` is the `]` itself).
                if line[end + 1..].starts_with('(') {
                    pos = open + 1;
                    continue;
                }
                let abs_start = line_start + open;
                let abs_end = line_start + end + 1;
                if !overlaps(&inline_codes, abs_start, abs_end) {
                    cx.report(
                        tzlint_ast::Span::new(abs_start as u32, abs_end as u32),
                        format!(
                            "Reversed link syntax: `({text_part})[{dest}]` — use `[{text_part}]({dest})`."
                        ),
                    );
                }
                pos = end + 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn normal_links_pass() {
        let input = "[text](https://example.com)\n";
        assert!(diagnose(&NoReversedLinks::new(), input).is_empty());
    }

    #[test]
    fn reversed_link_flagged() {
        let input = "(text)[https://example.com]\n";
        let diags = diagnose(&NoReversedLinks::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn normal_link_after_paren_text_passes() {
        assert!(diagnose(&NoReversedLinks::new(), "(text)[label](url)\n").is_empty());
    }

    #[test]
    fn many_open_parens_stay_linear() {
        // Only the last `(` forms a simple `(text)[url]` match; every earlier `(` shares
        // the same `)` and is rejected in one jump instead of rescanning per paren.
        let input = format!("{}x)[url]\n", "(".repeat(5000));
        assert_eq!(diagnose(&NoReversedLinks::new(), &input).len(), 1);
    }

    #[test]
    fn inline_code_is_exempt() {
        let input = "`(code)[url]`\n";
        assert!(diagnose(&NoReversedLinks::new(), input).is_empty());
    }

    #[test]
    fn fenced_code_is_exempt() {
        let input = "```\n(text)[url]\n```\n";
        assert!(diagnose(&NoReversedLinks::new(), input).is_empty());
    }

    #[test]
    fn escaped_open_paren_is_exempt() {
        let input = "\\(text)[url]\n";
        assert!(diagnose(&NoReversedLinks::new(), input).is_empty());
    }
}
