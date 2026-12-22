//! `no-bare-urls` (MD034) — flag bare URLs without formatting as link.

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-bare-urls";

/// Flags bare URLs without angle brackets or link formatting.
pub struct NoBareUrls {
    meta: RuleMeta,
}

impl NoBareUrls {
    /// Construct the rule.
    pub fn new() -> Self {
        NoBareUrls {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT, NodeKind::LINK])
                .for_language(Lang::JA),
        }
    }
}

impl Default for NoBareUrls {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoBareUrls {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() == NodeKind::LINK {
            let span_text = ctx.ast().text_of(node.span()).unwrap_or("");
            if !span_text.starts_with('<') && !span_text.contains("](") {
                ctx.report(
                    node.span(),
                    "Bare URL should be formatted as <URL> or [title](URL)",
                );
            }
            return;
        }

        if node.kind() != NodeKind::TEXT {
            return;
        }

        if let Some(parent) = node.parent()
            && parent.kind() == NodeKind::LINK
        {
            return;
        }

        let text = node.text();
        let mut start_idx = 0;
        while start_idx < text.len() {
            let slice = &text[start_idx..];
            let pos = match (slice.find("http://"), slice.find("https://")) {
                (Some(p1), Some(p2)) => std::cmp::min(p1, p2),
                (Some(p1), None) => p1,
                (None, Some(p2)) => p2,
                (None, None) => break,
            };

            let abs_pos = start_idx + pos;
            let preceded_by_angle = abs_pos > 0 && text.as_bytes()[abs_pos - 1] == b'<';
            let preceded_by_paren = abs_pos > 0 && text.as_bytes()[abs_pos - 1] == b'(';

            if !preceded_by_angle && !preceded_by_paren {
                let end_pos = text[abs_pos..]
                    .find([' ', '\t', '\n', '>', ')', ']'])
                    .map(|p| abs_pos + p)
                    .unwrap_or(text.len());

                ctx.report(
                    Span::new(
                        (node.span().start as usize + abs_pos) as u32,
                        (node.span().start as usize + end_pos) as u32,
                    ),
                    "Bare URL should be formatted as <URL> or [title](URL)",
                );
                start_idx = end_pos;
            } else {
                start_idx = abs_pos + 7;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn formatted_url_passes() {
        let source = "See <https://example.com> or [Link](https://example.com)\n";
        assert!(diagnose(&NoBareUrls::new(), source).is_empty());
    }

    #[test]
    fn bare_url_flagged() {
        let source = "See https://example.com directly\n";
        let diags = diagnose(&NoBareUrls::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
