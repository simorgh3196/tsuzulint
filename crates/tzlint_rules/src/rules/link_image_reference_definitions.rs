//! `link-image-reference-definitions` (MD053) — flag unused link/image reference definitions.

use std::collections::HashMap;
use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "link-image-reference-definitions";

/// Flags link/image reference definitions that are never used.
pub struct LinkImageReferenceDefinitions {
    meta: RuleMeta,
}

impl LinkImageReferenceDefinitions {
    /// Construct the rule.
    pub fn new() -> Self {
        LinkImageReferenceDefinitions {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for LinkImageReferenceDefinitions {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for LinkImageReferenceDefinitions {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let source = &ctx.ast().text;
        let mut defs = HashMap::new();

        // Collect definitions [ref]: url and their spans
        let mut byte_offset = 0;
        for line in source.split('\n') {
            let trimmed = line.trim();
            if trimmed.starts_with('[')
                && let Some(end) = trimmed.find("]:")
            {
                let label = trimmed[1..end].trim().to_lowercase();
                let start = byte_offset + line.find('[').unwrap_or(0);
                let len = line.len();
                defs.insert(label, Span::new(start as u32, (start + len) as u32));
            }
            byte_offset += line.len() + 1;
        }

        // Remove used references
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
                    defs.remove(&label);
                    i = second_end;
                }
            }
            i += 1;
        }

        for (label, span) in defs {
            ctx.report(
                span,
                format!("Unused link/image reference definition '[{}]'", label),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn used_reference_definition_passes() {
        let source = "[text][ref]\n\n[ref]: https://example.com\n";
        assert!(diagnose(&LinkImageReferenceDefinitions::new(), source).is_empty());
    }

    #[test]
    fn unused_reference_definition_flagged() {
        let source = "[ref]: https://example.com\n";
        let diags = diagnose(&LinkImageReferenceDefinitions::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
