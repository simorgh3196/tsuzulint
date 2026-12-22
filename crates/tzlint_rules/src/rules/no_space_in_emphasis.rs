//! `no-space-in-emphasis` (MD037) — flag spaces inside emphasis markers.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "no-space-in-emphasis";

/// Flags spaces inside emphasis markers (e.g. `** text **`).
pub struct NoSpaceInEmphasis {
    meta: RuleMeta,
}

impl NoSpaceInEmphasis {
    /// Construct the rule.
    pub fn new() -> Self {
        NoSpaceInEmphasis {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::ROOT]).for_language(Lang::JA),
        }
    }
}

impl Default for NoSpaceInEmphasis {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for NoSpaceInEmphasis {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::ROOT {
            return;
        }

        let source = &ctx.ast().text;
        let bytes = source.as_bytes();
        let len = bytes.len();
        let mut i = 0;

        while i < len {
            if (bytes[i] == b'*' || bytes[i] == b'_') && i + 1 < len {
                let marker_char = bytes[i];
                let is_double = bytes[i + 1] == marker_char;
                let marker_len = if is_double { 2 } else { 1 };
                let marker_str = if is_double {
                    if marker_char == b'*' { "**" } else { "__" }
                } else if marker_char == b'*' {
                    "*"
                } else {
                    "_"
                };

                if i + marker_len < len && bytes[i + marker_len] == b' ' {
                    // Search for closing marker with leading space
                    if let Some(pos) = source[i + marker_len + 1..].find(marker_str) {
                        let close_idx = i + marker_len + 1 + pos;
                        if close_idx > 0 && bytes[close_idx - 1] == b' ' {
                            ctx.report(
                                tzlint_ast::Span::new(i as u32, (close_idx + marker_len) as u32),
                                "Spaces inside emphasis markers",
                            );
                            i = close_idx + marker_len;
                            continue;
                        }
                    }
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
    fn clean_emphasis_passes() {
        let source = "Text **bold** text\n";
        assert!(diagnose(&NoSpaceInEmphasis::new(), source).is_empty());
    }

    #[test]
    fn space_in_emphasis_flagged() {
        let source = "Text ** bold ** text\n";
        let diags = diagnose(&NoSpaceInEmphasis::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
