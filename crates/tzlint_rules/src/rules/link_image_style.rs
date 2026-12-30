//! `link-image-style` (MD054) — flag link/image syntax styles that the config disables.
//!
//! Mirrors markdownlint: by default every style is allowed and the rule is a no-op. When a
//! style is disabled (`autolink`, `inline`, `full`, `collapsed`, `shortcut`, `url_inline`),
//! occurrences of it are flagged. `url_inline` additionally requires `[url](url)` links to be
//! rewritten as autolinks — they are flagged unless `url_inline` is on. Bare URLs (autolink
//! literals) are not part of markdownlint's style model and are never flagged.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{
    LineMap, ReferenceKind, collect_definitions_cx, nodes_of_kind_cx, parse_inline_link,
    parse_reference,
};

/// The rule id.
pub const ID: &str = "link-image-style";

/// Flags links/images whose syntax style is disabled by config.
pub struct LinkImageStyle {
    meta: RuleMeta,
    autolink: bool,
    inline: bool,
    full: bool,
    collapsed: bool,
    shortcut: bool,
    url_inline: bool,
}

impl LinkImageStyle {
    /// Construct the rule with default options (everything allowed → no-op).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options.
    pub fn from_options(options: &Value) -> Self {
        let get = |key: &str| options.get(key).and_then(Value::as_bool).unwrap_or(true);
        LinkImageStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
            autolink: get("autolink"),
            inline: get("inline"),
            full: get("full"),
            collapsed: get("collapsed"),
            shortcut: get("shortcut"),
            url_inline: get("url_inline"),
        }
    }
}

impl Default for LinkImageStyle {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `dest` is an absolute URL that can be written as an autolink (markdownlint's
/// `new URL(destination)` success plus no ` `, `<`, `>` characters).
fn autolink_able(dest: &str) -> bool {
    let Some(colon) = dest.find(':') else {
        return false;
    };
    let scheme = &dest[..colon];
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid && !dest.contains([' ', '<', '>'])
}

impl Rule for LinkImageStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        if self.autolink
            && self.inline
            && self.full
            && self.collapsed
            && self.shortcut
            && self.url_inline
        {
            return;
        }
        let map = LineMap::from_context(root, cx);
        let definitions = collect_definitions_cx(root, &map, cx);
        let dest_of = |label: &str| -> Option<String> {
            let key = crate::md_util::normalize_label(label);
            definitions
                .iter()
                .find(|d| d.label == key)
                .map(|d| d.destination.clone())
        };

        // Inline links/images and autolinks.
        for link in nodes_of_kind_cx(root, NodeKind::LINK, cx) {
            let node_text = link.text();
            if node_text.starts_with('<') {
                if !self.autolink {
                    cx.report(
                        link.span(),
                        "Autolink syntax is disabled by config.".to_string(),
                    );
                }
                continue;
            }
            if let Some((label, dest)) = parse_inline_link(node_text) {
                let is_error = !self.inline
                    || (!self.url_inline
                        && self.autolink
                        && !dest.contains(['"', '\''])
                        && label == dest.trim()
                        && autolink_able(dest.trim()));
                if is_error {
                    cx.report(
                        link.span(),
                        "Inline link syntax is disabled by config.".to_string(),
                    );
                }
            }
        }
        for image in nodes_of_kind_cx(root, NodeKind::IMAGE, cx) {
            if !self.inline {
                cx.report(
                    image.span(),
                    "Inline image syntax is disabled by config.".to_string(),
                );
            }
        }
        // Reference links/images: full / collapsed / shortcut.
        for node in nodes_of_kind_cx(root, NodeKind::LINK_REFERENCE, cx).chain(nodes_of_kind_cx(
            root,
            NodeKind::IMAGE_REFERENCE,
            cx,
        )) {
            if let Some((label, kind)) = parse_reference(node.text()) {
                // An empty destination (`[r]: <>`) is still a defined reference: only an
                // unresolved label skips the syntax check.
                if dest_of(&label).is_none() {
                    continue;
                }
                let disabled = match kind {
                    ReferenceKind::Shortcut => !self.shortcut,
                    ReferenceKind::Collapsed => !self.collapsed,
                    ReferenceKind::Full => !self.full,
                };
                if disabled {
                    let style = match kind {
                        ReferenceKind::Shortcut => "shortcut reference",
                        ReferenceKind::Collapsed => "collapsed reference",
                        ReferenceKind::Full => "full reference",
                    };
                    cx.report(
                        node.span(),
                        format!("{style} syntax is disabled by config."),
                    );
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
    fn defaults_flag_nothing() {
        let input = "<https://e.x> [t](https://e.x) [t][r] [t][] [t]\n\n[r]: https://e.x\n[t]: https://e.x\n";
        assert!(diagnose(&LinkImageStyle::new(), input).is_empty());
    }

    #[test]
    fn autolink_disabled_flags_autolinks() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "autolink": false }));
        let input = "<https://e.x>\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }

    #[test]
    fn inline_disabled_flags_inline_links() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "inline": false }));
        let input = "[text](https://e.x) ![alt](img.png)\n";
        assert_eq!(diagnose(&rule, input).len(), 2);
    }

    #[test]
    fn full_disabled_flags_full_references() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "full": false }));
        let input = "[text][ref]\n\n[ref]: https://e.x\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }

    #[test]
    fn collapsed_disabled_flags_collapsed_references() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "collapsed": false }));
        let input = "[text][]\n\n[text]: https://e.x\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }

    #[test]
    fn shortcut_disabled_flags_shortcut_references() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "shortcut": false }));
        let input = "[text]\n\n[text]: https://e.x\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
    }

    #[test]
    fn url_inline_off_flags_url_as_inline() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "url_inline": false }));
        let input = "[https://e.x](https://e.x)\n";
        assert_eq!(diagnose(&rule, input).len(), 1);
        // A titled or differently-labelled inline link is not a url_inline case.
        let input2 = "[click](https://e.x)\n";
        assert!(diagnose(&rule, input2).is_empty());
    }

    #[test]
    fn empty_destination_still_counts_as_reference() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "full": false }));
        assert_eq!(diagnose(&rule, "[x][r]\n\n[r]: <>\n").len(), 1);
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "shortcut": false }));
        assert_eq!(diagnose(&rule, "[t]\n\n[t]: <>\n").len(), 1);
    }

    #[test]
    fn bare_urls_are_never_flagged() {
        let rule = LinkImageStyle::from_options(&serde_json::json!({ "autolink": false }));
        let input = "https://e.x\n";
        assert!(diagnose(&rule, input).is_empty());
    }
}
