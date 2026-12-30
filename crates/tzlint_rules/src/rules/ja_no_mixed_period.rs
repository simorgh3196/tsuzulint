//! `ja-no-mixed-period` — flag mixing Japanese `。` and ASCII `.` as sentence terminators.
//!
//! Document-level: it registers [`NodeKind::ROOT`] and walks the subtree from its single
//! `check` call (visited-guarded, so a byte-valid but cyclic archive can neither loop nor OOM),
//! collecting `。` and qualifying `.` terminators, then reports the minority style.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::util::collect_non_code_text_runs_with_visited;

/// The rule id.
pub const ID: &str = "ja-no-mixed-period";

/// Flags the minority period style when both `。` and `.` terminators appear.
pub struct JaNoMixedPeriod {
    meta: RuleMeta,
}

impl JaNoMixedPeriod {
    /// Construct the rule (no options).
    pub fn new() -> Self {
        JaNoMixedPeriod {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }

    /// Collect `。` (Japanese) and qualifying `.` (English) terminator spans across the
    /// concatenated non-code text runs of one prose block, preserving absolute offsets.
    fn collect_runs(runs: &[(u32, &str)], ja_hits: &mut Vec<Span>, en_hits: &mut Vec<Span>) {
        let mut prev: Option<char> = None;
        let mut iter = runs
            .iter()
            .flat_map(|&(base, text)| {
                text.char_indices()
                    .map(move |(rel, c)| (base.saturating_add(rel as u32), c))
            })
            .peekable();
        while let Some((abs, c)) = iter.next() {
            let span = Span::new(abs, abs.saturating_add(c.len_utf8() as u32));
            match c {
                '。' => ja_hits.push(span),
                '.' => {
                    // A `.` counts as a sentence end only when followed by whitespace / end of
                    // block, and not between digits (a decimal like "1.5").
                    let after = iter.peek().map(|&(_, ch)| ch);
                    let looks_like_sentence_end = after.is_none_or(char::is_whitespace);
                    let looks_numeric = prev.is_some_and(|p| p.is_ascii_digit())
                        && after.is_some_and(|a| a.is_ascii_digit());
                    if looks_like_sentence_end && !looks_numeric {
                        en_hits.push(span);
                    }
                }
                _ => {}
            }
            prev = Some(c);
        }
    }
}

impl Default for JaNoMixedPeriod {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for JaNoMixedPeriod {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let mut ja_hits: Vec<Span> = Vec::new();
        let mut en_hits: Vec<Span> = Vec::new();

        let mut visited = vec![false; cx.ast().len()];
        if let Some(slot) = visited.get_mut(root.id().0 as usize) {
            *slot = true;
        }
        // One document-wide visited bitmap and one reused runs buffer: a diamond-DAG archive
        // cannot force shared subtrees to be re-walked once per block.
        let mut runs: Vec<(u32, &'ast str)> = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            match node.kind() {
                NodeKind::CODE | NodeKind::INLINE_CODE => {}
                NodeKind::PARAGRAPH | NodeKind::HEADING | NodeKind::TABLE_CELL => {
                    // Collect the block's non-code text runs in document order so a `.` directly
                    // before inline markup sees the following prose char (not end-of-node).
                    runs.clear();
                    collect_non_code_text_runs_with_visited(node, &mut visited, &mut runs);
                    Self::collect_runs(&runs, &mut ja_hits, &mut en_hits);
                }
                _ => {
                    let start = stack.len();
                    for child in node.children() {
                        let idx = child.id().0 as usize;
                        if let Some(slot) = visited.get_mut(idx)
                            && !*slot
                        {
                            *slot = true;
                            stack.push(child);
                        }
                    }
                    if let Some(tail) = stack.get_mut(start..) {
                        tail.reverse();
                    }
                }
            }
        }

        // Only a mix of both styles is a violation.
        if ja_hits.is_empty() || en_hits.is_empty() {
            return;
        }
        // Report the less-frequent style; on a tie, flag the ASCII `.`.
        let (minority, minority_label, majority_label) = if ja_hits.len() < en_hits.len() {
            (&ja_hits, "。", ".")
        } else {
            (&en_hits, ".", "。")
        };
        let message = format!(
            "句点の表記が混在しています。文書全体で多く使われている「{majority_label}」に合わせて「{minority_label}」を書き換えてください。"
        );
        for span in minority {
            cx.report(*span, message.as_str());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn flags_minority_period_style() {
        // Two `。` and one `.` → the ASCII `.` is the minority → one diagnostic.
        let diags = diagnose(&JaNoMixedPeriod::new(), "これは一文目。次の文。最後の文.\n");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("。"));
    }

    #[test]
    fn flags_japanese_period_when_it_is_the_minority() {
        // Two ASCII `.` and one `。` → the `。` is the minority → reported.
        let diags = diagnose(&JaNoMixedPeriod::new(), "First. Second. 日本語。\n");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("."));
    }

    #[test]
    fn single_style_is_clean() {
        assert!(diagnose(&JaNoMixedPeriod::new(), "一文目。二文目。\n").is_empty());
        assert!(diagnose(&JaNoMixedPeriod::new(), "First. Second.\n").is_empty());
    }

    #[test]
    fn periods_inside_code_are_not_counted() {
        // The `.` inside inline code is pruned (CODE/INLINE_CODE arm); only the prose `。` and
        // `.` are counted, so this still flags the minority.
        let diags = diagnose(&JaNoMixedPeriod::new(), "`x.y` の結果。Then done.\n");
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn period_before_inline_markup_is_not_a_terminator() {
        // `foo.*bar*`: the `.` is followed by the emphasis text `bar`, not whitespace/end.
        assert!(diagnose(&JaNoMixedPeriod::new(), "これは文です。foo.*bar*\n").is_empty());
    }

    #[test]
    fn decimal_dot_is_not_a_terminator() {
        // The `.` in "3.14" is between digits → not counted, so no mix with `。`.
        assert!(diagnose(&JaNoMixedPeriod::new(), "円周率は 3.14 です。\n").is_empty());
    }

    #[test]
    fn shared_subtree_is_visited_once_across_blocks() {
        // Two paragraphs share the same TEXT sibling chain (`共有。` + `.`). A document-wide
        // visited bitmap must collect the shared subtree only for the first block; otherwise the
        // second block re-counts the same `。` and `.` (a diamond-DAG DoS).
        use tzlint_ast::{Ast, Node, NodeId, OptionNodeId};
        use tzlint_pdk::Context;

        let ast = Ast {
            nodes: vec![
                Node {
                    kind: NodeKind::ROOT,
                    span: Span::new(0, 10),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::PARAGRAPH,
                    span: Span::new(0, 10),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(3)),
                    next_sibling: OptionNodeId::some(NodeId(2)),
                },
                Node {
                    kind: NodeKind::PARAGRAPH,
                    span: Span::new(0, 10),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(3)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::TEXT,
                    span: Span::new(0, 9),
                    parent: NodeId(1),
                    first_child: OptionNodeId::NONE,
                    next_sibling: OptionNodeId::some(NodeId(4)),
                },
                Node {
                    kind: NodeKind::TEXT,
                    span: Span::new(9, 10),
                    parent: NodeId(3),
                    first_child: OptionNodeId::NONE,
                    next_sibling: OptionNodeId::NONE,
                },
            ],
            text: "共有。.".to_string(),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();
        let rule = JaNoMixedPeriod::new();
        let mut cx = Context::new(archived, "ja-no-mixed-period".into(), Severity::Warning);
        if let Some(root) = NodeRef::root(archived) {
            rule.check(root, &mut cx);
        }
        let diags = cx.into_diagnostics();
        assert_eq!(diags.len(), 1, "{diags:?}");
    }

    #[test]
    fn cyclic_archive_does_not_hang() {
        // Like no-mixed, this rule self-walks the tree, so it must be cycle-safe.
        use std::sync::mpsc;
        use std::time::Duration;

        use tzlint_ast::{Ast, Node, NodeId, OptionNodeId};
        use tzlint_pdk::Context;

        let ast = Ast {
            nodes: vec![
                Node {
                    kind: NodeKind::ROOT,
                    span: Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::PARAGRAPH,
                    span: Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(1)), // self-cycle
                    next_sibling: OptionNodeId::NONE,
                },
            ],
            text: "x".to_string(),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).unwrap();

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let archived = tzlint_ast::access(&bytes).unwrap();
            let rule = JaNoMixedPeriod::new();
            let mut cx = Context::new(archived, "ja-no-mixed-period".into(), Severity::Warning);
            if let Some(root) = NodeRef::root(archived) {
                rule.check(root, &mut cx);
            }
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "the rule hung on a cyclic archive (visited guard regressed?)"
        );
    }
}
