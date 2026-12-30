//! `no-multiple-space-blockquote` (MD027) — flag multiple spaces after a blockquote `>` symbol.

use serde_json::Value;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, code_lines_cx};

/// The rule id.
pub const ID: &str = "no-multiple-space-blockquote";

/// Flags blockquote lines with more than one space after the `>` marker.
pub struct NoMultipleSpaceBlockquote {
    meta: RuleMeta,
    list_items: bool,
}

impl NoMultipleSpaceBlockquote {
    /// Construct the rule with default options (`list_items: true`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`list_items`).
    pub fn from_options(options: &Value) -> Self {
        let list_items = options
            .get("list_items")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        NoMultipleSpaceBlockquote {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            list_items,
        }
    }
}

impl Default for NoMultipleSpaceBlockquote {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether the text at `start` begins a list item marker.
fn is_list_marker(line: &str, start: usize) -> bool {
    let Some(rest) = line.get(start..) else {
        return false;
    };
    let mut chars = rest.chars();
    let Some(c) = chars.next() else {
        return false;
    };
    if matches!(c, '-' | '+' | '*') {
        return chars.next().is_some_and(|c| matches!(c, ' ' | '\t'));
    }
    if c.is_ascii_digit() {
        let mut count = c.len_utf8();
        for c in chars {
            if c.is_ascii_digit() {
                count += c.len_utf8();
            } else if matches!(c, '.' | ')') {
                // `count` points at the delimiter; the marker separator is the char after it.
                let Some(after) = rest.get(count + c.len_utf8()..) else {
                    return false;
                };
                return after.is_empty() || after.starts_with([' ', '\t']);
            } else {
                return false;
            }
        }
    }
    false
}

impl Rule for NoMultipleSpaceBlockquote {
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
            // Scan the leading sequence of blockquote markers, each `>` plus one optional space.
            // Up to three spaces of indent may precede the first marker (four would be an
            // indented code block, already excluded above).
            let bytes = content.as_bytes();
            let mut i = 0usize;
            let mut indent = 0usize;
            while bytes.get(i) == Some(&b' ') && indent < 3 {
                i += 1;
                indent += 1;
            }
            while bytes.get(i) == Some(&b'>') {
                i += 1;
                if bytes.get(i) == Some(&b' ') {
                    i += 1;
                }
                // Count any extra whitespace directly after the marker.
                let mut j = i;
                while bytes.get(j).is_some_and(|&b| matches!(b, b' ' | b'\t')) {
                    j += 1;
                }
                if j > i && j < bytes.len() && (self.list_items || !is_list_marker(content, j)) {
                    let start = byte_offset + i as u32;
                    cx.report(
                        Span::new(start, start + (j - i) as u32),
                        "Multiple spaces after blockquote symbol.",
                    );
                }
                i = j;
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
    fn single_space_passes() {
        let input = "> quoted\n> text\n";
        assert!(diagnose(&NoMultipleSpaceBlockquote::new(), input).is_empty());
    }

    #[test]
    fn multiple_spaces_flagged() {
        let input = ">  bad\n>   worse\n";
        let diags = diagnose(&NoMultipleSpaceBlockquote::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn nested_markers_checked() {
        let input = "> >  nested\n";
        let diags = diagnose(&NoMultipleSpaceBlockquote::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn code_block_contents_are_exempt() {
        assert!(
            diagnose(
                &NoMultipleSpaceBlockquote::new(),
                "```text\n>  literal\n```\n"
            )
            .is_empty()
        );
        // Indented code is not a blockquote either.
        assert!(diagnose(&NoMultipleSpaceBlockquote::new(), "    >  literal\n").is_empty());
        assert_eq!(
            diagnose(
                &NoMultipleSpaceBlockquote::new(),
                "```\ncode\n```\n>  bad\n"
            )
            .len(),
            1
        );
    }

    #[test]
    fn indented_blockquote_marker_is_checked() {
        let input = " >  bad\n";
        assert_eq!(diagnose(&NoMultipleSpaceBlockquote::new(), input).len(), 1);
    }

    #[test]
    fn list_items_false_skips_ordered_markers() {
        let rule =
            NoMultipleSpaceBlockquote::from_options(&serde_json::json!({ "list_items": false }));
        assert!(diagnose(&rule, ">  1. item\n").is_empty());
        assert!(diagnose(&rule, ">  12) item\n").is_empty());
        assert_eq!(diagnose(&rule, ">  text\n").len(), 1);
    }

    #[test]
    fn list_items_false_skips_list_markers() {
        let rule =
            NoMultipleSpaceBlockquote::from_options(&serde_json::json!({ "list_items": false }));
        let input = ">  - item\n";
        assert!(diagnose(&rule, input).is_empty());
        // Non-list content is still flagged.
        let input = ">  text\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }
}
