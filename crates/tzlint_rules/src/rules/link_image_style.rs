//! `link-image-style` (MD054) — flag inconsistent link and image style.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "link-image-style";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkStyle {
    Consistent,
    Inline,
    Reference,
}

/// Flags links/images that do not follow the specified style.
pub struct LinkImageStyle {
    meta: RuleMeta,
    style: LinkStyle,
}

impl LinkImageStyle {
    /// Construct the rule.
    pub fn new() -> Self {
        LinkImageStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
            style: LinkStyle::Consistent,
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(s) = options.get("style").and_then(|v| v.as_str()) {
            rule.style = match s {
                "inline" => LinkStyle::Inline,
                "reference" => LinkStyle::Reference,
                _ => LinkStyle::Consistent,
            };
        }
        rule
    }
}

impl Default for LinkImageStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for LinkImageStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let source = &ctx.ast().text;
        let bytes = source.as_bytes();
        let len = bytes.len();
        let mut i = 0;

        while i < len {
            if bytes[i] == b'['
                && let Some(end_bracket) = source[i..].find(']')
            {
                let first_end = i + end_bracket;
                if first_end + 1 < len && bytes[first_end + 1] == b'(' {
                    // Inline link: [text](url)
                    if let Some(end_paren) = source[first_end + 1..].find(')') {
                        let second_end = first_end + 1 + end_paren;
                        if self.style == LinkStyle::Reference {
                            ctx.report(
                                tzlint_ast::Span::new(i as u32, (second_end + 1) as u32),
                                "Link/image should use reference style",
                            );
                        }
                        i = second_end;
                    }
                } else if first_end + 1 < len && bytes[first_end + 1] == b'[' {
                    // Reference link: [text][ref]
                    if let Some(end_ref) = source[first_end + 1..].find(']') {
                        let second_end = first_end + 1 + end_ref;
                        if self.style == LinkStyle::Inline {
                            ctx.report(
                                tzlint_ast::Span::new(i as u32, (second_end + 1) as u32),
                                "Link/image should use inline style",
                            );
                        }
                        i = second_end;
                    }
                }
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn inline_link_passes_inline_style() {
        let source = "[text](https://example.com)\n";
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "style": "inline" }));
        assert!(diagnose(&rule, source).is_empty());
    }

    #[test]
    fn reference_link_flagged_under_inline_style() {
        let source = "[text][ref]\n\n[ref]: https://example.com\n";
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "style": "inline" }));
        let diags = diagnose(&rule, source);
        assert_eq!(diags.len(), 1);
    }
}
