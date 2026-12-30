//! `no-missing-space-at-heading` (MD018) — flag ATX style headings without space after hashes.

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{LineMap, code_lines_cx};

/// The rule id.
pub const ID: &str = "no-missing-space-at-heading";

/// Flags ATX headings missing a space after `#` (e.g. `#Heading`).
pub struct NoMissingSpaceAtHeading {
    meta: RuleMeta,
}

impl NoMissingSpaceAtHeading {
    /// Construct the rule.
    pub fn new() -> Self {
        NoMissingSpaceAtHeading {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]),
        }
    }
}

impl Default for NoMissingSpaceAtHeading {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoMissingSpaceAtHeading {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, root: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = root.text();
        let map = LineMap::from_context(root, cx);
        let code = code_lines_cx(root, &map, cx);
        let mut byte_offset = 0u32;

        for (index, line) in text.split_inclusive('\n').enumerate() {
            let line_len = line.len() as u32;
            if code.get(index).copied().unwrap_or(false) {
                byte_offset += line_len;
                continue;
            }
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') {
                let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
                if (1..=6).contains(&hashes) {
                    let rest = &trimmed[hashes..];
                    if !rest.is_empty()
                        && !rest.starts_with(' ')
                        && !rest.starts_with('\t')
                        && !rest.starts_with('\n')
                        && !rest.starts_with('\r')
                    {
                        cx.report(
                            Span::new(byte_offset, byte_offset + line_len),
                            "No space after hash on ATX style heading.",
                        );
                    }
                }
            }
            byte_offset += line_len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn valid_heading_passes() {
        let input = "# Heading\n\n## Subheading\n";
        assert!(diagnose(&NoMissingSpaceAtHeading::new(), input).is_empty());
    }

    #[test]
    fn code_block_contents_are_exempt() {
        assert!(diagnose(&NoMissingSpaceAtHeading::new(), "```\n#Heading\n```\n").is_empty());
        assert!(diagnose(&NoMissingSpaceAtHeading::new(), "    #Heading\n").is_empty());
        assert_eq!(
            diagnose(
                &NoMissingSpaceAtHeading::new(),
                "```\ncode\n```\n#Heading\n"
            )
            .len(),
            1
        );
    }

    #[test]
    fn missing_space_flagged() {
        let input = "#Heading\n";
        let diags = diagnose(&NoMissingSpaceAtHeading::new(), input);
        assert_eq!(diags.len(), 1);
    }
}
