//! `commands-show-output` (MD014) — flag code blocks where every command line is prefixed with a
//! dollar sign and no output is shown.

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

/// The rule id.
pub const ID: &str = "commands-show-output";

/// Flags `$ `-prefixed shell commands in code blocks that show no output.
pub struct CommandsShowOutput {
    meta: RuleMeta,
}

impl CommandsShowOutput {
    /// Construct the rule.
    pub fn new() -> Self {
        CommandsShowOutput {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::CODE]),
        }
    }
}

impl Default for CommandsShowOutput {
    fn default() -> Self {
        Self::new()
    }
}

/// The content lines of a code block (fence lines dropped for fenced blocks).
fn code_content_lines(text: &str) -> Vec<&str> {
    let trimmed = text.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        let mut lines: Vec<&str> = text.lines().collect();
        if lines.len() >= 2 {
            lines.remove(0);
            lines.pop();
        }
        lines
    } else {
        text.lines().collect()
    }
}

/// Whether a content line is a `$ `-prefixed shell command (optional leading whitespace).
fn is_dollar_command(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed
        .strip_prefix('$')
        .is_some_and(|rest| rest.starts_with([' ', '\t']))
}

impl Rule for CommandsShowOutput {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let lines = code_content_lines(node.text());
        if lines.is_empty() {
            return;
        }
        // Only flag when *every* line (blank lines included) is a `$` command — a code block that
        // also shows output is fine.
        if !lines.iter().all(|l| is_dollar_command(l)) {
            return;
        }
        let text = node.text();
        let mut byte_offset = 0u32;
        let is_fenced =
            text.trim_start().starts_with("```") || text.trim_start().starts_with("~~~");
        for (i, line) in text.split_inclusive('\n').enumerate() {
            let line_len = line.len() as u32;
            let content = line
                .strip_suffix("\r\n")
                .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
            if is_fenced && (i == 0 || i >= text.lines().count().saturating_sub(1)) {
                byte_offset += line_len;
                continue;
            }
            let leading = content.len() - content.trim_start().len();
            let start = byte_offset + leading as u32;
            cx.report(
                Span::new(start, start + 2),
                "Dollar sign used before a command without showing output.",
            );
            byte_offset += line_len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn all_dollar_commands_flagged() {
        let input = "```\n$ ls\n$ cat foo\n```\n";
        let diags = diagnose(&CommandsShowOutput::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn commands_with_output_pass() {
        let input = "```\n$ ls\nfoo bar\n$ cat foo\nHello\n```\n";
        assert!(diagnose(&CommandsShowOutput::new(), input).is_empty());
    }

    #[test]
    fn no_dollar_signs_pass() {
        let input = "```\nls\ncat foo\n```\n";
        assert!(diagnose(&CommandsShowOutput::new(), input).is_empty());
    }

    #[test]
    fn indented_code_flagged() {
        let input = "    $ ls\n    $ pwd\n";
        let diags = diagnose(&CommandsShowOutput::new(), input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn blank_line_suppresses_the_check() {
        let input = "```\n$ ls\n\n$ pwd\n```\n";
        assert!(diagnose(&CommandsShowOutput::new(), input).is_empty());
    }
}
