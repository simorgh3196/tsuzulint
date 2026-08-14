//! `no-multiple-space-blockquote` (MD027) — flag multiple spaces after a blockquote `>` symbol.

use serde_json::Value;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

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
    let rest = &line[start..];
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
            } else {
                return matches!(c, '.' | ')') && rest[count..].starts_with([' ', '\t']);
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
        let mut byte_offset = 0u32;
        for line in text.split_inclusive('\n') {
            let line_len = line.len() as u32;
            let content = line
                .strip_suffix("\r\n")
                .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
            // Scan the leading sequence of blockquote markers, each `>` plus one optional space.
            let bytes = content.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() && bytes[i] == b'>' {
                i += 1;
                if i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }
                // Count any extra whitespace directly after the marker.
                let mut j = i;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j > i && j < bytes.len() {
                    if self.list_items || !is_list_marker(content, j) {
                        let start = byte_offset + i as u32;
                        cx.report(
                            Span::new(start, start + (j - i) as u32),
                            "Multiple spaces after blockquote symbol.",
                        );
                    }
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
