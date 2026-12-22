//! `no-missing-space-closed-heading` (MD020) — flag missing space in closed ATX style headings.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-missing-space-closed-heading";

/// Flags missing space inside closed ATX headings (e.g. `#Heading#` or `# Heading#`).
pub struct NoMissingSpaceClosedHeading {
    meta: RuleMeta,
}

impl NoMissingSpaceClosedHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMissingSpaceClosedHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for NoMissingSpaceClosedHeading {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoMissingSpaceClosedHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let source = &ctx.ast().text;
        let mut byte_offset = 0;
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') && trimmed.ends_with('#') && trimmed.len() > 1 {
                let hashes_start = trimmed.chars().take_while(|c| *c == '#').count();
                let rest = &trimmed[hashes_start..];
                if !rest.starts_with(' ') || !rest.trim_end_matches('#').ends_with(' ') {
                    ctx.report(
                        tzlint_ast::Span::new(
                            byte_offset as u32,
                            (byte_offset + line.len()) as u32,
                        ),
                        "Missing space inside closed ATX heading",
                    );
                }
            }
            byte_offset += line.len() + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_closed_heading_passes() {
        let source = "# Heading #\n";
        assert!(diagnose(&NoMissingSpaceClosedHeading::new(), source).is_empty());
    }

    #[test]
    fn missing_space_closed_heading_flagged() {
        let source = "#Heading#\n";
        let diags = diagnose(&NoMissingSpaceClosedHeading::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
