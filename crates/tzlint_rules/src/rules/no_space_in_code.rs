//! `no-space-in-code` (MD038) — flag inline code spans with unnecessary space next to the
//! beginning or ending backticks.

use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-space-in-code";

/// Flags inline code spans whose content starts or ends with whitespace.
pub struct NoSpaceInCode {
    meta: RuleMeta,
}

impl NoSpaceInCode {
    /// Construct the rule.
    pub fn new() -> Self {
        NoSpaceInCode {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::INLINE_CODE]),
        }
    }
}

impl Default for NoSpaceInCode {
    fn default() -> Self {
        Self::new()
    }
}

/// The content of a code span (between the backtick delimiters), with single-space padding used
/// to escape an inner backtick already removed.
fn code_content(text: &str) -> &str {
    let backticks = text.bytes().take_while(|&b| b == b'`').count();
    if backticks == 0 || backticks >= text.len() {
        return "";
    }
    let content = &text[backticks..text.len() - backticks];
    // The CommonMark single-space padding for backtick-containing spans is trimmed by the
    // parser, so it is not a violation.
    if content.starts_with([' ', '\t'])
        && content.ends_with([' ', '\t'])
        && !content.trim().is_empty()
    {
        &content[1..content.len() - 1]
    } else {
        content
    }
}

impl Rule for NoSpaceInCode {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = node.text();
        let content = code_content(text);
        let leading_ws = content
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        let leading_content = content[leading_ws..].chars().next();
        // One separating space is required (and allowed) on a side whose neighbouring
        // content char is a backtick, so it cannot merge with the delimiter run.
        let leading_exempt = usize::from(leading_content == Some('`'));
        if leading_ws > leading_exempt && leading_content.is_some_and(|c| !c.is_whitespace()) {
            cx.report(node.span(), "Code span should not start with a space.");
        }
        let trailing_ws = content
            .bytes()
            .rev()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        let trailing_content = if trailing_ws >= content.len() {
            None
        } else {
            content[..content.len() - trailing_ws].chars().next_back()
        };
        let trailing_exempt = usize::from(trailing_content == Some('`'));
        if trailing_ws > trailing_exempt && trailing_content.is_some_and(|c| !c.is_whitespace()) {
            cx.report(node.span(), "Code span should not end with a space.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn clean_code_passes() {
        let input = "text `code` end\n";
        assert!(diagnose(&NoSpaceInCode::new(), input).is_empty());
    }

    #[test]
    fn leading_space_flagged() {
        let input = "text ` code` end\n";
        let diags = diagnose(&NoSpaceInCode::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn trailing_space_flagged() {
        let input = "text `code ` end\n";
        let diags = diagnose(&NoSpaceInCode::new(), input);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn single_space_padding_is_allowed() {
        // ` code ` — a single leading and trailing space is parser padding, not a violation.
        let input = "text ` code ` end\n";
        assert!(diagnose(&NoSpaceInCode::new(), input).is_empty());
    }

    #[test]
    fn double_padding_flagged() {
        let input = "text `  code  ` end\n";
        let diags = diagnose(&NoSpaceInCode::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn backtick_code_padding_passes() {
        let input = "text `` `backticks` `` end\n";
        assert!(diagnose(&NoSpaceInCode::new(), input).is_empty());
    }

    #[test]
    fn separating_space_next_to_backtick_content_passes() {
        assert!(diagnose(&NoSpaceInCode::new(), "`` `code``\n").is_empty());
        assert!(diagnose(&NoSpaceInCode::new(), "``code` ``\n").is_empty());
        assert_eq!(diagnose(&NoSpaceInCode::new(), "``  `code``\n").len(), 1);
    }

    #[test]
    fn space_only_content_passes() {
        let input = "text ` ` end\n";
        assert!(diagnose(&NoSpaceInCode::new(), input).is_empty());
    }
}
