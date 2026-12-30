//! LSP position encoding and diagnostic range/severity mapping.
//!
//! Diagnostics carry absolute byte spans into the document. LSP addresses text as 0-based
//! `(line, character)` pairs, where `character` is either a UTF-16 code-unit offset (the
//! default) or a UTF-8 byte offset when the client negotiates `"utf-8"`. Per LSP 3.17,
//! `\r\n`, `\n`, and standalone `\r` are all line terminators; [`LspLineIndex`] handles all
//! three consistently for both encodings.

use tzlint_core::LineIndex;
use tzlint_pdk::Severity;

/// How LSP `character` values are counted within a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PositionEncoding {
    /// UTF-16 code units (the LSP default; astral chars count as 2).
    #[default]
    Utf16,
    /// UTF-8 bytes from the start of the line.
    Utf8,
}

impl PositionEncoding {
    /// The wire name LSP uses in `initialize` capabilities (`positionEncoding`).
    #[must_use]
    pub const fn as_lsp_str(self) -> &'static str {
        match self {
            PositionEncoding::Utf16 => "utf-16",
            PositionEncoding::Utf8 => "utf-8",
        }
    }
}

/// A 0-based LSP position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    /// 0-based line index.
    pub line: u32,
    /// 0-based character offset in the negotiated encoding.
    pub character: u32,
}

/// Line index that treats `\n`, `\r\n`, and standalone `\r` as line terminators per LSP 3.17.
#[derive(Debug, Clone)]
pub struct LspLineIndex {
    /// Byte offset where each line starts (always starts with `0`).
    line_starts: Vec<usize>,
    /// Content end offset (excluding line terminator) for each line.
    line_ends: Vec<usize>,
}

impl LspLineIndex {
    /// Build a line index over `text`.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut line_starts = vec![0usize];
        let mut line_ends = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes.get(i).copied() {
                Some(b'\r') => {
                    line_ends.push(i);
                    if bytes.get(i + 1) == Some(&b'\n') {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    line_starts.push(i);
                }
                Some(b'\n') => {
                    line_ends.push(i);
                    i += 1;
                    line_starts.push(i);
                }
                _ => i += 1,
            }
        }
        line_ends.push(bytes.len());
        LspLineIndex {
            line_starts,
            line_ends,
        }
    }

    /// Map an absolute byte `offset` into `text` to a 0-based LSP [`Position`].
    #[must_use]
    pub fn position(&self, text: &str, offset: u32, encoding: PositionEncoding) -> Position {
        let mut end = (offset as usize).min(text.len());
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let line = self
            .line_starts
            .partition_point(|&start| start <= end)
            .saturating_sub(1);
        let line_start = self.line_starts.get(line).copied().unwrap_or(0);
        let line_end = self.line_ends.get(line).copied().unwrap_or(text.len());
        let clamped_end = end.min(line_end);
        let slice = text.get(line_start..clamped_end).unwrap_or("");
        let character = match encoding {
            PositionEncoding::Utf16 => slice.encode_utf16().count() as u32,
            PositionEncoding::Utf8 => slice.len() as u32,
        };
        Position {
            line: line as u32,
            character,
        }
    }

    /// Map an absolute byte range `[start, end)` to an LSP `(start, end)` position pair.
    #[must_use]
    pub fn range(
        &self,
        text: &str,
        start: u32,
        end: u32,
        encoding: PositionEncoding,
    ) -> (Position, Position) {
        (
            self.position(text, start, encoding),
            self.position(text, end, encoding),
        )
    }
}

/// Map an absolute byte `offset` into `text` to a 0-based LSP [`Position`].
///
/// `_index` is accepted for API compatibility with [`LineIndex`]; line breaks follow LSP 3.17
/// (`\r\n`, `\n`, and standalone `\r`).
#[must_use]
pub fn lsp_position(
    text: &str,
    _index: &LineIndex,
    offset: u32,
    encoding: PositionEncoding,
) -> Position {
    LspLineIndex::new(text).position(text, offset, encoding)
}

/// Map an absolute byte range `[start, end)` to an LSP `(start, end)` position pair.
#[must_use]
pub fn lsp_range(
    text: &str,
    _index: &LineIndex,
    start: u32,
    end: u32,
    encoding: PositionEncoding,
) -> (Position, Position) {
    LspLineIndex::new(text).range(text, start, end, encoding)
}

/// Map a [`Severity`] to the LSP `DiagnosticSeverity` numeric code:
/// `1` = Error, `2` = Warning, `3` = Information, `4` = Hint.
#[must_use]
pub const fn severity_to_lsp(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 1,
        Severity::Warning => 2,
        Severity::Info => 3,
        Severity::Hint => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(text: &str, offset: u32, encoding: PositionEncoding) -> (u32, u32) {
        let index = LspLineIndex::new(text);
        let p = index.position(text, offset, encoding);
        (p.line, p.character)
    }

    #[test]
    fn ascii_positions_are_zero_based() {
        let text = "hello\nworld";
        assert_eq!(pos(text, 0, PositionEncoding::Utf16), (0, 0));
        assert_eq!(pos(text, 3, PositionEncoding::Utf16), (0, 3));
        assert_eq!(pos(text, 6, PositionEncoding::Utf16), (1, 0));
        assert_eq!(pos(text, 6, PositionEncoding::Utf8), (1, 0));
        assert_eq!(pos(text, 8, PositionEncoding::Utf8), (1, 2));
    }

    #[test]
    fn standalone_cr_crlf_and_lf_are_all_line_breaks() {
        for (text, b_offset) in [("a\nb", 2), ("a\rb", 2), ("a\r\nb", 3)] {
            assert_eq!(
                pos(text, b_offset, PositionEncoding::Utf16),
                (1, 0),
                "utf16 text={text:?}"
            );
            assert_eq!(
                pos(text, b_offset, PositionEncoding::Utf8),
                (1, 0),
                "utf8 text={text:?}"
            );
        }
        // Mixed terminators.
        let mixed = "a\rb\r\nc\nd";
        assert_eq!(pos(mixed, 2, PositionEncoding::Utf16), (1, 0));
        assert_eq!(pos(mixed, 5, PositionEncoding::Utf16), (2, 0));
        assert_eq!(pos(mixed, 7, PositionEncoding::Utf16), (3, 0));
        assert_eq!(pos(mixed, 2, PositionEncoding::Utf8), (1, 0));
        assert_eq!(pos(mixed, 5, PositionEncoding::Utf8), (2, 0));
        assert_eq!(pos(mixed, 7, PositionEncoding::Utf8), (3, 0));
    }

    #[test]
    fn cjk_columns_are_one_unit_in_both_encodings() {
        // "あいう" is 9 UTF-8 bytes, 3 chars, 3 UTF-16 code units.
        let text = "あいう\nx";
        assert_eq!(pos(text, 0, PositionEncoding::Utf16), (0, 0));
        assert_eq!(pos(text, 3, PositionEncoding::Utf16), (0, 1));
        assert_eq!(pos(text, 6, PositionEncoding::Utf16), (0, 2));
        assert_eq!(pos(text, 3, PositionEncoding::Utf8), (0, 3));
        assert_eq!(pos(text, 6, PositionEncoding::Utf8), (0, 6));
        // Line 2 resets.
        assert_eq!(pos(text, 10, PositionEncoding::Utf16), (1, 0));
        assert_eq!(pos(text, 10, PositionEncoding::Utf8), (1, 0));
    }

    #[test]
    fn astral_emoji_counts_as_two_utf16_units_but_four_utf8_bytes() {
        let text = "😀x";
        // 'x' starts at byte 4.
        assert_eq!(pos(text, 0, PositionEncoding::Utf16), (0, 0));
        assert_eq!(pos(text, 4, PositionEncoding::Utf16), (0, 2));
        assert_eq!(pos(text, 4, PositionEncoding::Utf8), (0, 4));
        assert_eq!(pos(text, 5, PositionEncoding::Utf16), (0, 3));
        assert_eq!(pos(text, 5, PositionEncoding::Utf8), (0, 5));
    }

    #[test]
    fn multiline_with_mixed_scripts_and_emoji() {
        let text = "見出し\n\n😀 ﾊﾛｰ\nend";
        let line3_byte = "見出し\n\n😀 ".len() as u32;
        assert_eq!(pos(text, line3_byte, PositionEncoding::Utf16), (2, 3));
        assert_eq!(pos(text, line3_byte, PositionEncoding::Utf8), (2, 5));
        let end_byte = text.find("end").unwrap() as u32;
        assert_eq!(pos(text, end_byte, PositionEncoding::Utf16), (3, 0));
    }

    #[test]
    fn out_of_range_and_mid_char_offsets_clamp() {
        let text = "あx";
        // Byte 1 is inside 'あ' (0..3): clamps to offset 0.
        assert_eq!(pos(text, 1, PositionEncoding::Utf16), (0, 0));
        assert_eq!(pos(text, 1, PositionEncoding::Utf8), (0, 0));
        // Past the end clamps to the end.
        assert_eq!(pos(text, 999, PositionEncoding::Utf16), (0, 2));
        assert_eq!(pos(text, 999, PositionEncoding::Utf8), (0, 4));
    }

    #[test]
    fn lsp_range_maps_both_ends() {
        let text = "a😀b\nc";
        let index = LineIndex::new(text);
        let (start, end) = lsp_range(text, &index, 1, 5, PositionEncoding::Utf16);
        assert_eq!(
            start,
            Position {
                line: 0,
                character: 1
            }
        );
        assert_eq!(
            end,
            Position {
                line: 0,
                character: 3
            }
        );
        let (start, end) = lsp_range(text, &index, 1, 5, PositionEncoding::Utf8);
        assert_eq!(
            start,
            Position {
                line: 0,
                character: 1
            }
        );
        assert_eq!(
            end,
            Position {
                line: 0,
                character: 5
            }
        );
    }

    #[test]
    fn severity_mapping_matches_lsp_codes() {
        assert_eq!(severity_to_lsp(Severity::Error), 1);
        assert_eq!(severity_to_lsp(Severity::Warning), 2);
        assert_eq!(severity_to_lsp(Severity::Info), 3);
        assert_eq!(severity_to_lsp(Severity::Hint), 4);
    }
}
