//! `no-trailing-punctuation` (MD026) — flag trailing punctuation in headings.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-trailing-punctuation";

/// Flags headings ending with punctuation.
pub struct NoTrailingPunctuation {
    meta: RuleMeta,
    punctuation: String,
}

impl NoTrailingPunctuation {
    /// Construct the rule.
    pub fn new() -> Self {
        NoTrailingPunctuation {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::HEADING])
                .for_language(Lang::JA),
            punctuation: ".,;:!?".to_string(),
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(p) = options.get("punctuation").and_then(|v| v.as_str()) {
            rule.punctuation = p.to_string();
        }
        rule
    }
}

impl Default for NoTrailingPunctuation {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoTrailingPunctuation {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::HEADING {
            return;
        }

        let span = node.span();
        let text = node.text().trim();
        let heading_text = text.trim_end_matches('#').trim();

        if let Some(last) = heading_text.chars().last()
            && self.punctuation.contains(last)
        {
            ctx.report(
                span,
                format!("Heading trailing punctuation '{}' is forbidden", last),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn clean_heading_passes() {
        let source = "# Heading\n";
        assert!(diagnose(&NoTrailingPunctuation::new(), source).is_empty());
    }

    #[test]
    fn heading_with_period_flagged() {
        let source = "# Heading.\n";
        let diags = diagnose(&NoTrailingPunctuation::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
