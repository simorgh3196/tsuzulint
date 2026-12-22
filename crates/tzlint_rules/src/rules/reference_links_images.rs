//! `reference-links-images` (MD052) — flag undefined link or image references.

use std::collections::HashSet;
use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "reference-links-images";

/// Flags reference-style links/images that have no matching definition.
pub struct ReferenceLinksImages {
    meta: RuleMeta,
}

impl ReferenceLinksImages {
    /// Construct the rule.
    pub fn new() -> Self {
        ReferenceLinksImages {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for ReferenceLinksImages {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for ReferenceLinksImages {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let source = &ctx.ast().text;
        let mut defs = HashSet::new();

        // Collect definitions [ref]: url
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[')
                && let Some(end) = trimmed.find("]:")
            {
                let label = trimmed[1..end].trim().to_lowercase();
                defs.insert(label);
            }
        }

        // Search for reference links [text][ref] or [ref][]
        let bytes = source.as_bytes();
        let len = bytes.len();
        let mut i = 0;

        while i < len {
            if bytes[i] == b'['
                && let Some(end1) = source[i..].find(']')
            {
                let first_end = i + end1;
                if first_end + 1 < len
                    && bytes[first_end + 1] == b'['
                    && let Some(end2) = source[first_end + 1..].find(']')
                {
                    let second_end = first_end + 1 + end2;
                    let ref_label = source[first_end + 2..second_end].trim().to_lowercase();
                    let label = if ref_label.is_empty() {
                        source[i + 1..first_end].trim().to_lowercase()
                    } else {
                        ref_label
                    };

                    if !label.is_empty() && !defs.contains(&label) {
                        ctx.report(
                            tzlint_ast::Span::new(i as u32, (second_end + 1) as u32),
                            format!("Reference link/image label '{}' is not defined", label),
                        );
                    }
                    i = second_end;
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
    fn defined_reference_passes() {
        let source = "[text][ref]\n\n[ref]: https://example.com\n";
        assert!(diagnose(&ReferenceLinksImages::new(), source).is_empty());
    }

    #[test]
    fn undefined_reference_flagged() {
        let source = "[text][missing]\n";
        let diags = diagnose(&ReferenceLinksImages::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
