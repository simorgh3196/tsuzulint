//! `no-missing-space-closed-heading` (MD020) — flag closed ATX headings missing a space inside
//! the hashes (`#Heading 1#`).

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, code_lines_cx};

/// The rule id.
pub const ID: &str = "no-missing-space-closed-heading";

/// Flags closed ATX headings where a space is missing after the opening hashes or before the
/// closing hashes.
pub struct NoMissingSpaceClosedHeading {
    meta: RuleMeta,
}

impl NoMissingSpaceClosedHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMissingSpaceClosedHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoMissingSpaceClosedHeading {
    fn default() -> Self {
        Self::new()
    }
}

/// Analyze a closed ATX heading line. Returns the byte offset of the opening hashes, the number
/// of opening hashes, whether a space follows them, and whether a space precedes the closing
/// hashes. Only closed ATX headings (with a trailing hash run preceded by whitespace) match.
fn closed_atx_parts(line: &str) -> Option<(usize, usize, bool, bool)> {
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
    // The closing run must be preceded by whitespace (or the content ends in `\#`).
    let space_before_close = content.ends_with([' ', '\t']) || content.ends_with('\\');
    let space_after_open = after
        .bytes()
        .take_while(|&b| matches!(b, b' ' | b'\t'))
        .count()
        > 0;
    Some((leading, hashes, space_after_open, space_before_close))
}

impl Rule for NoMissingSpaceClosedHeading {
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
            if let Some((leading, hashes, left_ok, right_ok)) = closed_atx_parts(content) {
                if !left_ok {
                    let start = byte_offset + leading as u32;
                    cx.report(
                        Span::new(start, start + hashes as u32),
                        "No space after hash on closed ATX style heading.",
                    );
                }
                if !right_ok {
                    cx.report(
                        Span::new(byte_offset, byte_offset + line_len),
                        "No space before closing hash on closed ATX style heading.",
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
        let input = "```\n#Heading #\n```\n";
        assert!(diagnose(&NoMissingSpaceClosedHeading::new(), input).is_empty());
    }

    #[test]
    fn span_points_at_opening_hashes_despite_trailing_spaces() {
        let diags = diagnose(&NoMissingSpaceClosedHeading::new(), "#Heading #   \n");
        assert_eq!(diags.len(), 1);
        assert_eq!((diags[0].span.start, diags[0].span.end), (0, 1));
    }

    #[test]
    fn properly_spaced_closed_heading_passes() {
        let input = "# Heading #\n\n## Subheading ##\n";
        assert!(diagnose(&NoMissingSpaceClosedHeading::new(), input).is_empty());
    }

    #[test]
    fn missing_space_both_sides_flagged() {
        let input = "#Heading 1#\n";
        let diags = diagnose(&NoMissingSpaceClosedHeading::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn missing_space_on_right_flagged() {
        let input = "# Heading 1#\n";
        let diags = diagnose(&NoMissingSpaceClosedHeading::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn unclosed_heading_passes() {
        let input = "# Heading\n";
        assert!(diagnose(&NoMissingSpaceClosedHeading::new(), input).is_empty());
    }
}
