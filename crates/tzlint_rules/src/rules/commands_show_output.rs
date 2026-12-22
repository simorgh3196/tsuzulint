//! `commands-show-output` (MD014) — flag dollar signs used before commands without showing output.

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "commands-show-output";

/// Flags code blocks where every line starts with a prompt symbol '$'.
pub struct CommandsShowOutput {
    meta: RuleMeta,
}

impl CommandsShowOutput {
    /// Construct the rule.
    pub fn new() -> Self {
        CommandsShowOutput {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::CODE]).for_language(Lang::JA),
        }
    }
}

impl Default for CommandsShowOutput {
    fn default() -> Self {
        Self::new()
    }
}

impl Rule for CommandsShowOutput {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check(&self, node: NodeRef, ctx: &mut Context) {
        if node.kind() != NodeKind::CODE {
            return;
        }

        let text = node.text();
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("```") && !l.starts_with("~~~"))
            .collect();

        if !lines.is_empty() && lines.iter().all(|line| line.starts_with('$')) {
            ctx.report(
                node.span(),
                "Dollar signs should not be used before commands when not showing output",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn command_with_output_passes() {
        let source = "```bash\n$ ls\nfile1 file2\n```\n";
        assert!(diagnose(&CommandsShowOutput::new(), source).is_empty());
    }

    #[test]
    fn command_only_prompt_flagged() {
        let source = "```bash\n$ ls\n$ cd dir\n```\n";
        let diags = diagnose(&CommandsShowOutput::new(), source);
        assert_eq!(diags.len(), 1);
    }
}
