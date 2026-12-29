//! `no-multiple-space-closed-heading` (MD021) — flag closed ATX headings with multiple spaces
//! inside the hashes (`# Heading 1  ##`).

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, code_lines_cx};

/// The rule id.
pub const ID: &str = "no-multiple-space-closed-heading";

/// Flags closed ATX headings where more than one space separates the hashes from the content.
pub struct NoMultipleSpaceClosedHeading {
    meta: RuleMeta,
}

impl NoMultipleSpaceClosedHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMultipleSpaceClosedHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoMultipleSpaceClosedHeading {
    fn default() -> Self {
        Self::new()
    }
}

/// Analyze a closed ATX heading line; returns `(leading, hashes, left_spaces, right_spaces)` —
/// the space counts after the opening and before the closing hashes — for closed ATX headings
/// only.
fn closed_atx_spacing(line: &str) -> Option<(usize, usize, usize, usize)> {
    let trimmed = line.trim_end();
    if !trimmed.starts_with('#') {
        return None;
    }
    // Leading indent is at the line start, not the trimmed trailing whitespace.
    let leading = line.len() - line.trim_start().len();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &trimmed[hashes..];
    if after.is_empty() {
        return None;
    }
    let trailing = after.len() - after.trim_end_matches('#').len();
    if trailing == 0 {
        return None;
    }
    let content = &after[..after.len() - trailing];
    if content.is_empty() || content.trim().is_empty() {
        return None;
    }
    if !(content.ends_with([' ', '\t']) || content.ends_with('\\')) {
        return None;
    }
    let left_spaces = after
        .bytes()
        .take_while(|&b| matches!(b, b' ' | b'\t'))
        .count();
    let right_spaces = content
        .bytes()
        .rev()
        .take_while(|&b| matches!(b, b' ' | b'\t'))
        .count();
    Some((leading, hashes, left_spaces, right_spaces))
}

impl Rule for NoMultipleSpaceClosedHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::from_context(root, cx);
        let code = code_lines_cx(root, &map, cx);
        let mut byte_offset = 0u32;
        for (index, line) in text.split_inclusive('\n').enumerate() {
            let line_len = line.len() as u32;
            if code.get(index).copied().unwrap_or(false) {
                byte_offset += line_len;
                continue;
            }
            let content = line
                .strip_suffix("\r\n")
                .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
            if let Some((leading, hashes, left_spaces, right_spaces)) = closed_atx_spacing(content)
            {
                if left_spaces >= 2 {
                    let start = byte_offset + leading as u32 + hashes as u32;
                    cx.report(
                        Span::new(start, start + left_spaces as u32),
                        "Multiple spaces after hash on closed ATX style heading.",
                    );
                }
                if right_spaces >= 2 {
                    cx.report(
                        Span::new(byte_offset, byte_offset + line_len),
                        "Multiple spaces before closing hash on closed ATX style heading.",
                    );
                }
            }
            byte_offset += line_len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn code_block_contents_are_exempt() {
        let input = "```\n#  Heading  ##\n```\n";
        assert!(diagnose(&NoMultipleSpaceClosedHeading::new(), input).is_empty());
    }

    #[test]
    fn span_starts_after_hashes_despite_trailing_spaces() {
        let diags = diagnose(&NoMultipleSpaceClosedHeading::new(), "#  Heading #   \n");
        assert_eq!(diags.len(), 1);
        assert_eq!((diags[0].span.start, diags[0].span.end), (1, 3));
    }

    #[test]
    fn single_space_closed_heading_passes() {
        let input = "# Heading #\n";
        assert!(diagnose(&NoMultipleSpaceClosedHeading::new(), input).is_empty());
    }

    #[test]
    fn multiple_space_both_sides_flagged() {
        let input = "#  Heading  ##\n";
        let diags = diagnose(&NoMultipleSpaceClosedHeading::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn multiple_space_right_side_flagged() {
        let input = "# Heading  #\n";
        let diags = diagnose(&NoMultipleSpaceClosedHeading::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
