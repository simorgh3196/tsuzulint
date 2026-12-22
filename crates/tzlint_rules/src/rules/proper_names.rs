//! `proper-names` (MD044) — flag improper capitalization of proper names.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "proper-names";

/// Flags incorrect capitalization of specified proper names.
pub struct ProperNames {
    meta: RuleMeta,
    names: Vec<String>,
}

impl ProperNames {
    /// Construct the rule.
    pub fn new() -> Self {
        ProperNames {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TEXT]).for_language(Lang::JA),
            names: vec!["JavaScript".to_string(), "GitHub".to_string()],
        }
    }

    /// Construct from options.
    pub fn from_options(options: &serde_json::Value) -> Self {
        let mut rule = Self::new();
        if let Some(arr) = options.get("names").and_then(|v| v.as_array()) {
            rule.names = arr
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
        }
        rule
    }
}

impl Default for ProperNames {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for ProperNames {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::TEXT {
            return;
        }

        let text = node.text();
        for proper in &self.names {
            let lower_proper = proper.to_lowercase();
            let lower_text = text.to_lowercase();

            let mut start = 0;
            while let Some(pos) = lower_text[start..].find(&lower_proper) {
                let abs_pos = start + pos;
                let actual = &text[abs_pos..abs_pos + proper.len()];
                if actual != proper {
                    ctx.report(
                        node.span(),
                        format!("Proper name should be capitalized as '{}'", proper),
                    );
                }
                start = abs_pos + proper.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn proper_capitalization_passes() {
        let source = "We use JavaScript and GitHub.\n";
        assert!(diagnose(&ProperNames::new(), source).is_empty());
    }

    #[test]
    fn improper_capitalization_flagged() {
        let source = "We use javascript and github.\n";
        let diags = diagnose(&ProperNames::new(), source);
        assert_eq!(diags.len(), 2);
    }
}
