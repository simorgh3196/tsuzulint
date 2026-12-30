//! `proper-names` (MD044) — flag proper names written with the wrong capitalization.
//!
//! Mirrors markdownlint: configured `names` are matched case-insensitively with word
//! boundaries (allowing `_` immediately adjacent to the name), longest names first, across
//! text, code (fenced + inline, when `code_blocks`) and HTML content (when `html_elements`).
//! Matches inside autolinks/bare URLs are excluded, and overlapping matches from different
//! names report only once.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{nodes_in_document_order_cx, nodes_of_kind_cx};

/// The rule id.
pub const ID: &str = "proper-names";

/// Flags proper names that are not written with the configured capitalization.
pub struct ProperNames {
    meta: RuleMeta,
    /// Configured names, longest first (ties by alphabetical order) like markdownlint.
    names: Vec<String>,
    code_blocks: bool,
    html_elements: bool,
}

impl ProperNames {
    /// Construct the rule with default options (no names configured → no-op).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`names`, `code_blocks`, `html_elements`).
    pub fn from_options(options: &Value) -> Self {
        let mut names: Vec<String> = options
            .get("names")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        let code_blocks = options
            .get("code_blocks")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let html_elements = options
            .get("html_elements")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        ProperNames {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            names,
            code_blocks,
            html_elements,
        }
    }
}

impl Default for ProperNames {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `c` counts as a word character (markdownlint's JS `\w`: ASCII alphanumeric or `_`).
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `text[pos..]` starts with `name`, case-insensitively (char-wise).
fn matches_ci_at(text: &str, name: &str, pos: usize) -> bool {
    let mut t = text[pos..].chars();
    let mut n = name.chars();
    loop {
        match (t.next(), n.next()) {
            (Some(a), Some(b)) => {
                if a.to_lowercase().next() != b.to_lowercase().next() {
                    return false;
                }
            }
            (Some(_), None) => return true,
            (None, Some(_)) => return false,
            (None, None) => return true,
        }
    }
}

/// Whether a match at `pos` (length `name.len()` bytes) has markdownlint's word-boundary
/// shape `\b_*(name)_*\b`: any `_` immediately before the name must be preceded by a
/// non-word char (or the start), and any `_` immediately after must be followed by a
/// non-word char (or the end).
fn boundary_ok(text: &str, match_len: usize, pos: usize) -> bool {
    let mut before = pos;
    for c in text[..pos].chars().rev() {
        if c == '_' {
            before -= c.len_utf8();
        } else {
            break;
        }
    }
    if before > 0
        && let Some(prev) = text[..before].chars().last()
        && is_word_char(prev)
    {
        return false;
    }
    let after = pos + match_len;
    for c in text[after..].chars() {
        if c == '_' {
            continue;
        }
        if is_word_char(c) {
            return false;
        }
        break;
    }
    true
}

impl Rule for ProperNames {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        if self.names.is_empty() {
            return;
        }
        // All nodes we scan, in document order.
        let nodes: Vec<NodeRef> = nodes_in_document_order_cx(root, cx)
            .filter(|n| match n.kind() {
                NodeKind::TEXT => true,
                NodeKind::CODE | NodeKind::INLINE_CODE => self.code_blocks,
                NodeKind::HTML => self.html_elements,
                _ => false,
            })
            .collect();
        // Autolinks / bare URLs: names inside them must not be flagged. Ordinary inline
        // links (`[text](url)`) are not excluded — their display text is checked; only
        // the destination (never a scanned TEXT node) stays out.
        let link_spans: Vec<(usize, usize)> = nodes_of_kind_cx(root, NodeKind::LINK, cx)
            .filter(|n| {
                let text = n.text();
                let scheme = |p: &str| {
                    text.as_bytes()
                        .get(..p.len())
                        .is_some_and(|b| b.eq_ignore_ascii_case(p.as_bytes()))
                };
                text.starts_with('<')
                    || scheme("http://")
                    || scheme("https://")
                    || text.starts_with("www.")
            })
            .map(|n| (n.span().start as usize, n.span().end as usize))
            .collect();
        // Already-flagged ranges: overlapping matches from shorter names are skipped.
        let mut flagged: Vec<(usize, usize)> = Vec::new();

        for node in nodes {
            let text = node.text();
            let base = node.span().start as usize;
            for name in &self.names {
                let name_chars = name.chars().count();
                let mut pos = 0usize;
                while pos < text.len() {
                    if matches_ci_at(text, name, pos) {
                        // Byte length of the matched region (the name chars, case-varied).
                        let match_len: usize = text[pos..]
                            .chars()
                            .take(name_chars)
                            .map(char::len_utf8)
                            .sum();
                        let (start, end) = (base + pos, base + pos + match_len);
                        let overlaps = |range: &(usize, usize)| start < range.1 && range.0 < end;
                        if boundary_ok(text, match_len, pos)
                            && !link_spans.iter().any(overlaps)
                            && !flagged.iter().any(overlaps)
                        {
                            let matched = &text[pos..pos + match_len];
                            if matched != name {
                                cx.report(
                                    tzlint_ast::Span::new(start as u32, end as u32),
                                    format!("Expected: {name}; Actual: {matched}"),
                                );
                            }
                            flagged.push((start, end));
                        }
                        pos += match_len;
                    } else {
                        pos += text[pos..].chars().next().map_or(1, char::len_utf8);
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

    const NAMES: &str = r#"{"names": ["JavaScript", "GitHub"]}"#;

    #[test]
    fn no_names_is_noop() {
        let input = "javascript is lowercase\n";
        assert!(diagnose(&ProperNames::new(), input).is_empty());
    }

    #[test]
    fn wrong_case_flagged() {
        let rule = ProperNames::from_options(&serde_json::from_str(NAMES).unwrap());
        let input = "javascript is fun\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("Expected: JavaScript"));
    }

    #[test]
    fn correct_case_passes() {
        let rule = ProperNames::from_options(&serde_json::from_str(NAMES).unwrap());
        let input = "JavaScript and GitHub are fun\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn code_blocks_are_checked_by_default() {
        let rule = ProperNames::from_options(&serde_json::from_str(NAMES).unwrap());
        let input = "```\njavascript\n```\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }

    #[test]
    fn code_blocks_can_be_excluded() {
        let rule = ProperNames::from_options(
            &serde_json::from_str(r#"{"names": ["JavaScript"], "code_blocks": false}"#).unwrap(),
        );
        let input = "```\njavascript\n```\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn word_boundary_respected() {
        let rule = ProperNames::from_options(&serde_json::from_str(NAMES).unwrap());
        // "Javascripty" is not a standalone occurrence of the name.
        let input = "Javascripty thing\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn empty_names_are_ignored() {
        let rule = ProperNames::from_options(&serde_json::json!({ "names": [""] }));
        assert!(diagnose(&rule, "a\n").is_empty());
        let rule = ProperNames::from_options(&serde_json::json!({ "names": ["", "JavaScript"] }));
        assert_eq!(diagnose(&rule, "javascript\n").len(), 1);
    }

    #[test]
    fn ordinary_link_text_is_checked() {
        let rule = ProperNames::from_options(&serde_json::json!({ "names": ["JavaScript"] }));
        assert_eq!(diagnose(&rule, "[javascript](/target)\n").len(), 1);
    }

    #[test]
    fn name_adjacent_to_japanese_is_flagged() {
        // JS `\w` is ASCII-only, so a Japanese char after the name is a word boundary.
        let rule = ProperNames::from_options(&serde_json::json!({ "names": ["JavaScript"] }));
        assert_eq!(diagnose(&rule, "javascriptの使い方\n").len(), 1);
    }

    #[test]
    fn name_inside_autolink_is_excluded() {
        let rule = ProperNames::from_options(&serde_json::from_str(NAMES).unwrap());
        let input = "see https://JavaScript.example.com now\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
