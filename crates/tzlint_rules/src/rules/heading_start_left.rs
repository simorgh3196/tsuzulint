//! `heading-start-left` (MD023) — flag headings indented by one or more spaces.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::nodes_of_kind;

/// The rule id.
pub const ID: &str = "heading-start-left";

/// Flags headings whose content starts with leading whitespace (container prefixes like
/// blockquote `>` markers are excluded by the parser, so indentation here is real indentation).
pub struct HeadingStartLeft {
    meta: RuleMeta,
}

impl HeadingStartLeft {
    /// Construct the rule.
    pub fn new() -> Self {
        HeadingStartLeft {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for HeadingStartLeft {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for HeadingStartLeft {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        for heading in nodes_of_kind(root, NodeKind::HEADING) {
            let text = heading.text();
            let content_line = text.lines().next().unwrap_or("");
            if content_line.starts_with([' ', '\t']) {
                cx.report(
                    heading.span(),
                    "Heading should start at the beginning of the line.",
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
    fn headings_at_line_start_pass() {
        let input = "# H\n\n## H2\n";
        assert!(diagnose(&HeadingStartLeft::new(), input).is_empty());
    }

    #[test]
    fn blockquote_heading_passes() {
        let input = "> # Quoted\n";
        assert!(diagnose(&HeadingStartLeft::new(), input).is_empty());
    }

    #[test]
    fn indented_heading_flagged() {
        let input = "  # Indented\n";
        let diags = diagnose(&HeadingStartLeft::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn extra_indent_inside_blockquote_flagged() {
        let input = ">   # Indented in quote\n";
        let diags = diagnose(&HeadingStartLeft::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
