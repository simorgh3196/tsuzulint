//! `table-column-style` (MD060) — flag table rows whose pipe layout deviates from a style.
//!
//! Mirrors markdownlint: the rows considered are the header row, the delimiter row and every
//! data row of a table. Styles: `aligned` (every pipe sits at the same display column as the
//! header row's pipes), `compact` (every pipe is surrounded by exactly one space, except at
//! the row edges) and `tight` (no space around pipes). The default `any` reports the errors of
//! whichever allowed style has the fewest violations, so a table that is merely not-aligned but
//! perfectly compact is clean. `aligned_delimiter` additionally requires the delimiter row to
//! align with the header row when a compact/tight style is in force.

use serde_json::Value;
use tzlint_ast::NodeKind;
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

use crate::md_util::{display_width, strip_container_prefix};

/// The rule id.
pub const ID: &str = "table-column-style";

/// A single `|` divider in a row: its byte offset in the line and its display-width column.
#[derive(Clone, Copy)]
struct Divider {
    offset: usize,
    effective: usize,
}

/// One reportable violation: the table-relative line index, the pipe's byte offset in that
/// line, and the markdownlint-mirrored detail message.
#[derive(Clone)]
struct Error {
    line: usize,
    offset: usize,
    detail: String,
}

/// Whether a backtick run of length `len` occurs in `bytes[from..]`.
fn has_closing_run(bytes: &[u8], from: usize, len: usize) -> bool {
    let mut i = from;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'`' {
            let mut j = i;
            while bytes.get(j) == Some(&b'`') {
                j += 1;
            }
            if j - i == len {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

/// Byte offsets of the unescaped, out-of-code-span `|` dividers in a table row line. A
/// backtick run opens a code span only when a closing run of equal length exists later in
/// the line, so an unclosed backtick cannot hide the remaining dividers.
fn divider_offsets(line: &str) -> Vec<usize> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut in_code = false;
    let mut open_len = 0usize;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'\\' => i += 2, // an escaped char (e.g. `\|` or `\\`) is literal content
            b'`' => {
                let mut j = i;
                while bytes.get(j) == Some(&b'`') {
                    j += 1;
                }
                if in_code {
                    if j - i == open_len {
                        in_code = false;
                    }
                } else if has_closing_run(bytes, j, j - i) {
                    in_code = true;
                    open_len = j - i;
                }
                i = j;
            }
            b'|' if !in_code => {
                out.push(i);
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// Whether a line is a GFM delimiter row (only `|`, `:`, `-` and whitespace, with a `-`).
fn is_delimiter_line(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.contains('-') && t.chars().all(|c| matches!(c, '|' | ':' | '-' | ' ' | '\t'))
}

/// A token of a table row for the compact/tight spacing analysis.
enum Tok {
    /// Whitespace run `[start, end)` in bytes.
    Ws(usize, usize),
    /// Content (anything that is not whitespace or a divider).
    Content,
    /// A `|` divider at byte `offset`.
    Divider(usize),
}

/// Tokenize a row line into dividers, whitespace runs and content runs.
fn tokenize(line: &str, dividers: &[usize]) -> Vec<Tok> {
    let bytes = line.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0usize;
    let mut di = 0usize;
    while let Some(&byte) = bytes.get(i) {
        if dividers.get(di) == Some(&i) {
            toks.push(Tok::Divider(i));
            di += 1;
            i += 1;
            continue;
        }
        if matches!(byte, b' ' | b'\t') {
            let start = i;
            while bytes.get(i).is_some_and(|&b| matches!(b, b' ' | b'\t')) {
                i += 1;
            }
            toks.push(Tok::Ws(start, i));
        } else {
            while let Some(&inner) = bytes.get(i) {
                if matches!(inner, b' ' | b'\t') {
                    break;
                }
                if dividers.get(di) == Some(&i) {
                    break;
                }
                i += 1;
            }
            toks.push(Tok::Content);
        }
    }
    toks
}

/// Flags table rows whose pipes do not follow the configured column style.
pub struct TableColumnStyle {
    meta: RuleMeta,
    style: String,
    aligned_delimiter: bool,
}

impl TableColumnStyle {
    /// Construct the rule with default options (`style: \"any\"`).
    pub fn new() -> Self {
        Self::from_options(&Value::Null)
    }

    /// Construct the rule from config options (`style`, `aligned_delimiter`).
    pub fn from_options(options: &Value) -> Self {
        let style = options
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("any")
            .to_string();
        let aligned_delimiter = options
            .get("aligned_delimiter")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        TableColumnStyle {
            meta: RuleMeta::new(ID, Severity::Warning, vec![NodeKind::TABLE]),
            style,
            aligned_delimiter,
        }
    }
}

impl Default for TableColumnStyle {
    fn default() -> Self {
        Self::new()
    }
}

/// The errors of checking every row after `rows[0]` against the reference row `rows[0]`'s
/// divider columns (markdownlint's `checkStyleAligned`): each divider of a checked row must
/// match one of the reference row's remaining divider columns, in order; once all reference
/// columns are matched, extra dividers are ignored.
fn check_aligned(rows: &[(usize, Vec<Divider>)], detail: &str) -> Vec<Error> {
    let mut errs = Vec::new();
    let Some(first) = rows.first() else {
        return errs;
    };
    let reference: Vec<usize> = first.1.iter().map(|d| d.effective).collect();
    for (line, row) in rows.iter().skip(1) {
        let mut remaining = reference.clone();
        for div in row {
            if remaining.is_empty() {
                break;
            }
            if let Some(pos) = remaining.iter().position(|&c| c == div.effective) {
                remaining.remove(pos);
            } else {
                errs.push(Error {
                    line: *line,
                    offset: div.offset,
                    detail: detail.to_string(),
                });
            }
        }
    }
    errs
}

/// Collect the compact/tight violations of a single row (markdownlint's per-divider checks).
fn scan_row(
    line: usize,
    line_text: &str,
    dividers: &[Divider],
    compact: &mut Vec<Error>,
    tight: &mut Vec<Error>,
) {
    let offsets: Vec<usize> = dividers.iter().map(|d| d.offset).collect();
    let toks = tokenize(line_text, &offsets);
    let row_end = line_text.len();
    for (i, tok) in toks.iter().enumerate() {
        let Tok::Divider(offset) = tok else {
            continue;
        };
        // Space to the left of the pipe.
        if i > 0
            && let Some(prev) = i.checked_sub(1).and_then(|idx| toks.get(idx))
        {
            match prev {
                Tok::Ws(start, end) => {
                    if end - start != 1 {
                        compact.push(Error {
                            line,
                            offset: *offset,
                            detail: "Table pipe has extra space to the left for style \"compact\""
                                .to_string(),
                        });
                    }
                    tight.push(Error {
                        line,
                        offset: *offset,
                        detail: "Table pipe has space to the left for style \"tight\"".to_string(),
                    });
                }
                _ => {
                    compact.push(Error {
                        line,
                        offset: *offset,
                        detail: "Table pipe is missing space to the left for style \"compact\""
                            .to_string(),
                    });
                }
            }
        }
        // Space to the right of the pipe (trailing whitespace at the row end is exempt).
        if let Some(next) = toks.get(i + 1) {
            match next {
                Tok::Ws(start, end) => {
                    if *end != row_end {
                        if end - start != 1 {
                            compact.push(Error {
                                line,
                                offset: *offset,
                                detail:
                                    "Table pipe has extra space to the right for style \"compact\""
                                        .to_string(),
                            });
                        }
                        tight.push(Error {
                            line,
                            offset: *offset,
                            detail: "Table pipe has space to the right for style \"tight\""
                                .to_string(),
                        });
                    }
                }
                _ => {
                    compact.push(Error {
                        line,
                        offset: *offset,
                        detail: "Table pipe is missing space to the right for style \"compact\""
                            .to_string(),
                    });
                }
            }
        }
    }
}

impl Rule for TableColumnStyle {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, table: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let text = table.text();
        let table_start = table.span().start as usize;
        let raw_lines: Vec<&str> = text.split('\n').collect();
        // Analyze CR-stripped, container-prefix-stripped lines; diagnostic offsets still
        // use the original line starts and prefix lengths.
        let mut lines: Vec<&str> = Vec::with_capacity(raw_lines.len());
        let mut prefix_lens: Vec<usize> = Vec::with_capacity(raw_lines.len());
        for raw in &raw_lines {
            let no_cr = raw.strip_suffix('\r').unwrap_or(raw);
            let stripped = strip_container_prefix(no_cr);
            prefix_lens.push(no_cr.len() - stripped.len());
            lines.push(stripped);
        }
        // The delimiter row is the first delimiter-shaped line after the header row (the AST
        // drops it, so it must be re-derived from the source); the header itself (which may
        // coincidentally match) is never a candidate.
        let Some(delim) = lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, l)| is_delimiter_line(l))
            .map(|(i, _)| i)
        else {
            return;
        };
        // Rows in markdownlint's order: header, delimiter, then every data row.
        let mut indices: Vec<usize> = vec![0, delim];
        indices.extend(delim + 1..lines.len());

        let mut line_offsets = Vec::with_capacity(raw_lines.len());
        let mut acc = 0usize;
        for l in &raw_lines {
            line_offsets.push(acc);
            acc += l.len() + 1;
        }

        let row_infos: Vec<(usize, Vec<Divider>)> = indices
            .iter()
            .map(|&line| {
                let Some(line_text) = lines.get(line).copied() else {
                    return (line, Vec::new());
                };
                let dividers = divider_offsets(line_text)
                    .into_iter()
                    .map(|off| Divider {
                        offset: off,
                        effective: display_width(line_text.get(..off).unwrap_or("")),
                    })
                    .collect();
                (line, dividers)
            })
            .collect();

        let style_aligned_allowed = self.style == "any" || self.style == "aligned";
        let style_compact_allowed = self.style == "any" || self.style == "compact";
        let style_tight_allowed = self.style == "any" || self.style == "tight";

        // Errors if the "aligned" style is in force.
        let mut aligned_errs = Vec::new();
        if style_aligned_allowed {
            aligned_errs = check_aligned(
                &row_infos,
                "Table pipe does not align with header for style \"aligned\"",
            );
        }

        // Errors if "compact" or "tight" is in force.
        let mut compact_errs = Vec::new();
        let mut tight_errs = Vec::new();
        if (style_compact_allowed || style_tight_allowed)
            && !(style_aligned_allowed && aligned_errs.is_empty())
        {
            if self.aligned_delimiter && row_infos.len() >= 2 {
                let delim_errs = check_aligned(
                    row_infos.get(..2).unwrap_or_default(),
                    "Table pipe does not align with header for option \"aligned_delimiter\"",
                );
                compact_errs.extend(delim_errs.clone());
                tight_errs.extend(delim_errs);
            }
            for (line, dividers) in &row_infos {
                scan_row(
                    *line,
                    lines.get(*line).copied().unwrap_or(""),
                    dividers,
                    &mut compact_errs,
                    &mut tight_errs,
                );
            }
        }

        // Report the allowed style with the fewest violations (markdownlint's selection order).
        let mut errs = aligned_errs;
        if style_compact_allowed && (!style_aligned_allowed || compact_errs.len() < errs.len()) {
            errs = compact_errs;
        }
        if style_tight_allowed
            && (tight_errs.len() < errs.len() || (!style_aligned_allowed && !style_compact_allowed))
        {
            errs = tight_errs;
        }

        for e in errs {
            let line_offset = line_offsets.get(e.line).copied().unwrap_or(0);
            let prefix_len = prefix_lens.get(e.line).copied().unwrap_or(0);
            let abs = table_start + line_offset + prefix_len + e.offset;
            cx.report(
                tzlint_ast::Span::new(abs as u32, (abs + 1) as u32),
                e.detail,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::diagnose;

    #[test]
    fn default_any_aligned_table_passes() {
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        assert!(diagnose(&TableColumnStyle::new(), input).is_empty());
    }

    #[test]
    fn aligned_style_flags_misaligned_row() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "aligned" }));
        let input = "| a   | b |\n| --- | - |\n| 1 | 2 |\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 2);
        assert!(diags[0].message.contains("aligned"));
    }

    #[test]
    fn aligned_style_flags_misaligned_delimiter() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "aligned" }));
        let input = "| a   | b |\n| - | - |\n| 1   | 2 |\n";
        // The delimiter row is misaligned; the data row aligns with the header.
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 2);
    }

    #[test]
    fn compact_style_flags_extra_space() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "compact" }));
        let input = "| a | b |\n| - | - |\n| 1  | 2 |\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("compact"));
    }

    #[test]
    fn compact_style_passes_single_spaces() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "compact" }));
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn tight_style_flags_all_spaces() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "tight" }));
        let input = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        // Three rows × four pipes-with-adjacent-space.
        assert_eq!(diagnose(&rule, input).len(), 12);
    }

    #[test]
    fn tight_style_passes_no_spaces() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "tight" }));
        let input = "|a|b|\n|-|-|\n|1|2|\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn any_style_reports_fewest_errors() {
        // Violates aligned (2), compact (1) and tight; "any" reports compact's single error.
        let input = "| a | b |\n| - | - |\n| 1  | 2 |\n";
        let diags = diagnose(&TableColumnStyle::new(), input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("compact"));
    }

    #[test]
    fn aligned_delimiter_option_flags_delimiter() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({
            "style": "compact",
            "aligned_delimiter": true
        }));
        let input = "| a | b |\n| --- | - |\n| 1 | 2 |\n";
        // The delimiter row does not align with the header row.
        assert_eq!(diagnose(&rule, input).len(), 2);
    }

    #[test]
    fn unclosed_backtick_does_not_hide_later_pipes() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "aligned" }));
        let input = "| `a | b |\n| -- | - |\n| x | y |\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 2);
        assert!(diags[0].message.contains("aligned"));
    }

    #[test]
    fn crlf_table_passes_compact() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "compact" }));
        let input = "| a | b |\r\n| - | - |\r\n| 1 | 2 |\r\n";
        assert!(diagnose(&rule, input).is_empty());
    }

    #[test]
    fn header_row_is_not_the_delimiter() {
        let rule = TableColumnStyle::from_options(
            &serde_json::json!({ "style": "compact", "aligned_delimiter": true }),
        );
        let input = "| - | - |\n| --- | --- |\n| a | b |\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 2);
        assert!(diags[0].message.contains("aligned_delimiter"));
    }

    #[test]
    fn blockquote_table_rows_are_checked() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "compact" }));
        let input = "> | a | b |\n> | - | - |\n> | 1  | 2 |\n";
        let diags = diagnose(&rule, input);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("compact"));
        // The span points at the pipe in the original (prefixed) line.
        assert_eq!(diags[0].span.start, 31);
    }

    #[test]
    fn wide_characters_align_by_display_width() {
        let rule = TableColumnStyle::from_options(&serde_json::json!({ "style": "aligned" }));
        // `あ` is two columns wide, so the pipes sit at display columns 5/9 — the same as the
        // delimiter and a padded data row.
        let aligned = "| あ | b |\n| -- | - |\n| 1  | 2 |\n";
        assert!(diagnose(&rule, aligned).is_empty());
        // Without the extra padding the data row no longer aligns.
        let misaligned = "| あ | b |\n| -- | - |\n| 1 | 2 |\n";
        assert_eq!(diagnose(&rule, misaligned).len(), 2);
    }
}
