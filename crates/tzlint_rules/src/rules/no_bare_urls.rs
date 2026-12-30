//! `no-bare-urls` (MD034) — flag bare URLs that should be wrapped in angle brackets.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind_cx;

/// The rule id.
pub const ID: &str = "no-bare-urls";

/// Flags URL autolinks written without surrounding `<…>` (the parser recognizes them via the GFM
/// autolink-literal extension and produces a link whose text is the URL itself).
pub struct NoBareUrls {
    meta: RuleMeta,
}

impl NoBareUrls {
    /// Construct the rule.
    pub fn new() -> Self {
        NoBareUrls {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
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

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        for link in nodes_of_kind_cx(root, NodeKind::LINK, cx) {
            let text = link.text();
            // Autolinks written with `<…>` start with `<`; inline links start with `[`; a bare
            // URL starts directly with the scheme or `www.`. Schemes match ASCII
            // case-insensitively (`HTTP://…` is a bare URL too).
            let scheme = |p: &str| {
                text.as_bytes()
                    .get(..p.len())
                    .is_some_and(|b| b.eq_ignore_ascii_case(p.as_bytes()))
            };
            let bare = scheme("http://") || scheme("https://") || text.starts_with("www.");
            if bare {
                cx.report(
                    link.span(),
                    format!("Bare URL used: `{text}` — wrap it in `<{text}>`."),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn bare_url_flagged() {
        let input = "Visit https://example.com now\n";
        let diags = diagnose(&NoBareUrls::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn scheme_case_is_insensitive() {
        assert_eq!(
            diagnose(&NoBareUrls::new(), "HTTP://example.com\n").len(),
            1
        );
        assert_eq!(
            diagnose(&NoBareUrls::new(), "HtTpS://example.com\n").len(),
            1
        );
    }

    #[test]
    fn www_url_flagged() {
        let input = "See www.example.com\n";
        assert_eq!(diagnose(&NoBareUrls::new(), input).len(), 1);
    }

    #[test]
    fn wrapped_autolink_passes() {
        let input = "Visit <https://example.com> now\n";
        assert!(diagnose(&NoBareUrls::new(), input).is_empty());
    }

    #[test]
    fn inline_link_passes() {
        let input = "[example](https://example.com)\n";
        assert!(diagnose(&NoBareUrls::new(), input).is_empty());
    }

    #[test]
    fn url_in_code_is_exempt() {
        let input = "```\nhttps://example.com\n```\n";
        assert!(diagnose(&NoBareUrls::new(), input).is_empty());
    }
}
