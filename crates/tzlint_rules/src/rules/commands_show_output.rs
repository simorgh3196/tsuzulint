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

/// The fence run at the start of `line`: `(fence byte, run length)`, after stripping any
/// blockquote container prefix and up to three spaces of indent. `None` for non-fence lines.
fn fence_run(line: &str) -> Option<(u8, usize)> {
    let stripped = crate::md_util::strip_container_prefix(line);
    let indent = stripped.len() - stripped.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let s = &stripped[indent..];
    let fence = *s.as_bytes().first()?;
    if fence != b'`' && fence != b'~' {
        return None;
    }
    let len = s.bytes().take_while(|&b| b == fence).count();
    (len >= 3).then_some((fence, len))
}

/// Whether `line` closes a fence opened by `open`: same fence char, run at least as long as
/// the opening run, and nothing but whitespace after it.
fn is_closing_fence(line: &str, open: (u8, usize)) -> bool {
    let stripped = crate::md_util::strip_container_prefix(line);
    let indent = stripped.len() - stripped.trim_start_matches(' ').len();
    if indent > 3 {
        return false;
    }
    let s = &stripped[indent..];
    let (fence, open_len) = open;
    let run = s.bytes().take_while(|&b| b == fence).count();
    run >= open_len && s[run..].trim().is_empty()
}

/// The content lines of a code block (fence lines dropped for fenced blocks). The closing
/// fence line is dropped only when it really closes the opening fence; an unclosed block
/// (EOF first) keeps every content line.
fn code_content_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.len() >= 2
        && let Some(first) = lines.first().copied()
        && let Some(open) = fence_run(first)
    {
        lines.remove(0);
        if let Some(last) = lines.last()
            && is_closing_fence(last, open)
        {
            lines.pop();
        }
    }
    lines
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
        // Line count and closing-fence verdict are computed once, not per line.
        let total_lines = text.lines().count();
        let open = text.lines().next().and_then(fence_run);
        let has_closing = open.is_some_and(|o| {
            text.lines()
                .last()
                .is_some_and(|last| is_closing_fence(last, o))
        });
        let base = node.span().start;
        let mut byte_offset = 0u32;
        for (i, line) in text.split_inclusive('\n').enumerate() {
            let line_len = line.len() as u32;
            let content = line
                .strip_suffix("\r\n")
                .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
            let is_fence_line = open.is_some() && (i == 0 || (has_closing && i + 1 == total_lines));
            if !is_fence_line {
                let leading = content.len() - content.trim_start().len();
                let start = base + byte_offset + leading as u32;
                cx.report(
                    Span::new(start, start + 2),
                    "Dollar sign used before a command without showing output.",
                );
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
    fn unclosed_fence_still_checks_last_line() {
        assert_eq!(diagnose(&CommandsShowOutput::new(), "```\n$ ls").len(), 1);
        assert!(diagnose(&CommandsShowOutput::new(), "```\n$ ls\noutput").is_empty());
    }

    #[test]
    fn non_closing_fence_lines_are_content() {
        // A different fence character, or a shorter run, does not close the block.
        assert!(diagnose(&CommandsShowOutput::new(), "```\n$ ls\n~~~\n").is_empty());
        assert!(diagnose(&CommandsShowOutput::new(), "````\n$ ls\n```\n").is_empty());
    }

    #[test]
    fn diagnostic_span_is_absolute() {
        let diags = diagnose(&CommandsShowOutput::new(), "intro\n\n```\n$ ls\n```\n");
        assert_eq!(diags.len(), 1);
        assert_eq!((diags[0].span.start, diags[0].span.end), (11, 13));
    }

    #[test]
    fn blank_line_suppresses_the_check() {
        let input = "```\n$ ls\n\n$ pwd\n```\n";
        assert!(diagnose(&CommandsShowOutput::new(), input).is_empty());
    }
}
