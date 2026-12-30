//! `no-space-in-emphasis` (MD037) — flag spaces just inside emphasis/strong markers.
//!
//! Spaced emphasis (`* em *`) does not parse as emphasis in CommonMark; the markers survive as
//! literal text. Like markdownlint, this rule scans text runs for bare `*`/`_` markers (1–3
//! chars), pairs them in document order, and flags whitespace hugging either side.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_in_document_order_cx;

/// The rule id.
pub const ID: &str = "no-space-in-emphasis";

/// Flags whitespace just inside emphasis/strong markers.
pub struct NoSpaceInEmphasis {
    meta: RuleMeta,
}

impl NoSpaceInEmphasis {
    /// Construct the rule.
    pub fn new() -> Self {
        NoSpaceInEmphasis {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoSpaceInEmphasis {
    fn default() -> Self {
        Self::new()
    }
}

/// A bare marker run (`*`, `**`, `***`, `_`, `__`, `___`) found in text, with its absolute
/// byte offset in the document.
#[derive(Clone, Copy)]
struct MarkerHit {
    offset: usize,
    marker: &'static str,
}

/// Scan a text node for bare marker runs of 1–3 identical chars.
fn marker_hits(node: NodeRef<'_>) -> Vec<MarkerHit> {
    let text = node.text();
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'*' || b == b'_' {
            let mut j = i;
            while bytes.get(j) == Some(&b) {
                j += 1;
            }
            let run = j - i;
            // A marker escaped by an odd run of backslashes is literal text, not a candidate.
            let mut backslashes = 0usize;
            let mut k = i;
            while k > 0 && bytes.get(k - 1) == Some(&b'\\') {
                backslashes += 1;
                k -= 1;
            }
            if (1..=3).contains(&run) && backslashes.is_multiple_of(2) {
                out.push(MarkerHit {
                    offset: node.span().start as usize + i,
                    marker: match run {
                        1 => {
                            if b == b'*' {
                                "*"
                            } else {
                                "_"
                            }
                        }
                        2 => {
                            if b == b'*' {
                                "**"
                            } else {
                                "__"
                            }
                        }
                        _ => {
                            if b == b'*' {
                                "***"
                            } else {
                                "___"
                            }
                        }
                    },
                });
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

impl Rule for NoSpaceInEmphasis {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        // Group bare markers by their parent (markers in different blocks never pair).
        for node in nodes_in_document_order_cx(root, cx) {
            let children: Vec<NodeRef> = node
                .children()
                .filter(|c| c.kind() == NodeKind::TEXT)
                .collect();
            if children.is_empty() {
                continue;
            }
            let mut hits = Vec::new();
            for child in children {
                hits.extend(marker_hits(child));
            }
            // Pair consecutive markers per kind and length (`*` never pairs with `_`,
            // and `*` never with `**`).
            let mut keys: Vec<&'static str> = Vec::new();
            for hit in &hits {
                if !keys.contains(&hit.marker) {
                    keys.push(hit.marker);
                }
            }
            for key in keys {
                let group: Vec<MarkerHit> =
                    hits.iter().copied().filter(|h| h.marker == key).collect();
                for pair in group.chunks(2) {
                    let Some(&start) = pair.first() else {
                        continue;
                    };
                    let Some(&end) = pair.get(1) else {
                        continue;
                    };
                    if start.offset == end.offset {
                        continue;
                    }
                    // Whitespace directly after the opening marker, followed by a non-space.
                    let after = text.get(start.offset + start.marker.len()..).unwrap_or("");
                    let ws: usize = after
                        .bytes()
                        .take_while(|b| matches!(b, b' ' | b'\t'))
                        .count();
                    if ws > 0
                        && after
                            .get(ws..)
                            .and_then(|rest| rest.chars().next())
                            .is_some_and(|c| !c.is_whitespace())
                    {
                        cx.report(
                            tzlint_ast::Span::new(
                                (start.offset + start.marker.len()) as u32,
                                (start.offset + start.marker.len() + ws) as u32,
                            ),
                            format!("Spaces inside emphasis markers: `{}`", start.marker),
                        );
                    }
                    // Whitespace directly before the closing marker, preceded by a non-space.
                    let before = text.get(..end.offset).unwrap_or("");
                    let ws_end: usize = before
                        .bytes()
                        .rev()
                        .take_while(|b| matches!(b, b' ' | b'\t'))
                        .count();
                    if ws_end > 0
                        && before
                            .len()
                            .checked_sub(ws_end + 1)
                            .and_then(|idx| before.as_bytes().get(idx))
                            .is_some_and(|b| !matches!(b, b' ' | b'\t' | b'\n'))
                    {
                        cx.report(
                            tzlint_ast::Span::new((end.offset - ws_end) as u32, end.offset as u32),
                            format!("Spaces inside emphasis markers: `{}`", end.marker),
                        );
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
    fn plain_emphasis_passes() {
        let input = "*em* and **strong** and _u_\n";
        assert!(diagnose(&NoSpaceInEmphasis::new(), input).is_empty());
    }

    #[test]
    fn leading_space_flagged() {
        let input = "a * em*\n";
        assert_eq!(diagnose(&NoSpaceInEmphasis::new(), input).len(), 1);
    }

    #[test]
    fn trailing_space_flagged() {
        let input = "a *em *\n";
        assert_eq!(diagnose(&NoSpaceInEmphasis::new(), input).len(), 1);
    }

    #[test]
    fn both_sides_flagged_twice() {
        let input = "a ** em **\n";
        assert_eq!(diagnose(&NoSpaceInEmphasis::new(), input).len(), 2);
    }

    #[test]
    fn underscore_style_also_checked() {
        let input = "a _ em _\n";
        assert_eq!(diagnose(&NoSpaceInEmphasis::new(), input).len(), 2);
    }

    #[test]
    fn intraword_underscores_pass() {
        let input = "snake_case and a_b_c\n";
        assert!(diagnose(&NoSpaceInEmphasis::new(), input).is_empty());
    }

    #[test]
    fn escaped_markers_are_not_candidates() {
        assert!(diagnose(&NoSpaceInEmphasis::new(), "a \\* em\\*\n").is_empty());
    }

    #[test]
    fn markers_pair_per_kind_and_length() {
        assert_eq!(
            diagnose(&NoSpaceInEmphasis::new(), "a_b and * bad*\n").len(),
            1
        );
    }

    #[test]
    fn unpaired_marker_passes() {
        let input = "just a * star\n";
        assert!(diagnose(&NoSpaceInEmphasis::new(), input).is_empty());
    }
}
