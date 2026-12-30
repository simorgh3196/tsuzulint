//! Shared, pure text and AST helpers used by several rules. No panics.

use tzlint_ast::NodeKind;
use tzlint_pdk::NodeRef;

/// Sentence-terminating delimiters (ASCII and full-width), delimiter-inclusive when splitting.
const SENTENCE_DELIMITERS: [char; 6] = ['.', '!', '?', '。', '！', '？'];

/// Split `text` into sentences on [`SENTENCE_DELIMITERS`].
///
/// Each sentence includes its terminating delimiter and has leading whitespace trimmed; empty
/// pieces are dropped. A trailing run with no delimiter is returned as a final sentence.
pub fn split_sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if SENTENCE_DELIMITERS.contains(&c) {
            let end = i + c.len_utf8();
            let sentence = text[start..end].trim_start();
            if !sentence.is_empty() {
                sentences.push(sentence);
            }
            start = end;
        }
    }
    if start < text.len() {
        let tail = text[start..].trim_start();
        if !tail.is_empty() {
            sentences.push(tail);
        }
    }
    sentences
}

/// Collapse each `http://`/`https://` run to a single `・` so a long URL counts as one character
/// and the dots inside it are not treated as sentence boundaries.
pub fn strip_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("http://") || rest.starts_with("https://") {
            out.push('・');
            // Consume the URL run up to (but not including) the next whitespace or closing mark.
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '」' | '）' | ')' | '、' | '。'))
                .unwrap_or(rest.len());
            rest = &rest[end..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Whether `c` is a Han ideograph in CJK Unified (`U+4E00..=U+9FFF`) or Extension A
/// (`U+3400..=U+4DBF`). Deliberately narrow: the iteration mark `々` (U+3005), CJK Compatibility
/// Ideographs, and Extension B+ are excluded (preserve for parity — do not widen).
pub fn is_kanji(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF)
}

/// Whether `c` is in the half-width katakana block (`U+FF61..=U+FF9F`). This is the *whole* block,
/// so it also includes half-width punctuation/brackets/sound-marks (｡ ｢ ｣ ･ ｰ ﾞ ﾟ) — intentional;
/// do not tighten.
pub fn is_halfwidth_kana(c: char) -> bool {
    matches!(c as u32, 0xFF61..=0xFF9F)
}

/// Whether `c` is a full-width Latin letter (`Ａ–Ｚ` `U+FF21..=U+FF3A`, `ａ–ｚ` `U+FF41..=U+FF5A`).
pub fn is_fullwidth_alpha(c: char) -> bool {
    matches!(c as u32, 0xFF21..=0xFF3A | 0xFF41..=0xFF5A)
}

/// Whether `c` is a full-width Japanese character: Hiragana, Katakana, Han/Kanji (including
/// Extension A/B+ and compatibility ideographs) or the iteration marks `々`/`〇`/`〻`.
pub fn is_japanese_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F // Hiragana
            | 0x30A0..=0x30FF // Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0x20000..=0x2FA1F // CJK Extension B+ / Compatibility Ideographs Supplement
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x3005 // 々
            | 0x3007 // 〇
            | 0x303B // 〻
    )
}

/// Whether `c` is one of the Japanese sentence punctuation marks `、` or `。`.
pub fn is_japanese_punctuation(c: char) -> bool {
    matches!(c, '、' | '。')
}

/// The character immediately before byte index `idx`, together with its byte offset.
pub fn prev_char(text: &str, idx: usize) -> Option<(usize, char)> {
    let before = text.get(..idx)?;
    let c = before.chars().next_back()?;
    Some((idx.checked_sub(c.len_utf8())?, c))
}

/// The character starting at byte index `idx`.
pub fn next_char(text: &str, idx: usize) -> Option<(usize, char)> {
    let c = text.get(idx..)?.chars().next()?;
    Some((idx, c))
}

/// The canonical Japanese sentence terminators: `。`, ASCII/full-width `!`/`?`, and `\n`.
const CANONICAL_SENTENCE_TERMINATORS: [char; 6] = ['。', '!', '?', '！', '？', '\n'];

/// The canonical Japanese sentence terminator: `。`, ASCII/full-width `!`/`?`, or a newline.
pub fn is_sentence_terminator(c: char) -> bool {
    CANONICAL_SENTENCE_TERMINATORS.contains(&c)
}

/// Like [`is_sentence_terminator`], but with a rule-configured `kuten` primary period character in
/// place of `。` (e.g. `max-ten`'s configurable `kuten` option). The `! ? ！ ？` and `\n`
/// terminators are always recognized.
pub fn is_sentence_terminator_with(c: char, kuten: char) -> bool {
    (c != '。' && is_sentence_terminator(c)) || c == kuten
}

/// A zero-allocation iterator over raw sentence byte ranges (relative to the source text).
///
/// Each yielded `(start, end)` range includes its terminating delimiter; a trailing run with no
/// terminator is yielded as a final range. Empty pieces are never yielded, and unlike
/// [`split_sentences`] the ranges are not trimmed.
#[derive(Clone)]
pub struct SentenceRanges<'a> {
    text: &'a str,
    start: usize,
    chars: core::str::CharIndices<'a>,
    kuten: char,
    done: bool,
}

/// Create a zero-allocation iterator over raw sentence byte ranges in `text`, terminating on
/// [`is_sentence_terminator_with`] with the supplied `kuten`.
pub fn sentence_ranges(text: &str, kuten: char) -> SentenceRanges<'_> {
    SentenceRanges {
        text,
        start: 0,
        chars: text.char_indices(),
        kuten,
        done: false,
    }
}

impl Iterator for SentenceRanges<'_> {
    type Item = (usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        for (i, c) in self.chars.by_ref() {
            if is_sentence_terminator_with(c, self.kuten) {
                let end = i + c.len_utf8();
                let start = self.start;
                self.start = end;
                return Some((start, end));
            }
        }
        self.done = true;
        if self.start < self.text.len() {
            let start = self.start;
            self.start = self.text.len();
            Some((start, self.text.len()))
        } else {
            None
        }
    }
}

/// Sentence terminators shared by the morphology-backed Japanese rules to preserve their existing
/// textlint-parity sentence splitting: Japanese `。`, ASCII/full-width `.`/`!`/`?`, but no
/// newline.
pub const MORPHOLOGY_SENTENCE_TERMINATORS: [char; 7] = ['。', '．', '.', '！', '？', '!', '?'];

/// A zero-allocation, monotone sentence-index cursor over one prose block's text.
///
/// Morphology rules query the sentence index of source-ordered token byte offsets. The cursor
/// scans the block text at most once across all queries (`O(block_len)` total) and never allocates.
pub struct SentenceCursor<'a> {
    block_text: &'a str,
    block_start: u32,
    char_iter: core::str::CharIndices<'a>,
    sentence_idx: usize,
    terminators: &'a [char],
}

impl<'a> SentenceCursor<'a> {
    /// Create a cursor over `block_text` (whose absolute source origin is `block_start`) using an
    /// explicit terminator character set.
    pub fn with_terminators(
        block_text: &'a str,
        block_start: u32,
        terminators: &'a [char],
    ) -> Self {
        Self {
            block_text,
            block_start,
            char_iter: block_text.char_indices(),
            sentence_idx: 0,
            terminators,
        }
    }

    /// The sentence index at absolute byte offset `abs_byte_offset`: the number of terminators
    /// strictly before that offset in the block.
    ///
    /// Queries are expected in monotone non-decreasing order so the total scan is `O(block_len)`;
    /// a smaller offset simply returns the current (later) index without rewinding. Offsets before
    /// the block or past its end clamp to the block boundaries.
    pub fn sentence_of(&mut self, abs_byte_offset: u32) -> usize {
        let upto =
            (abs_byte_offset.saturating_sub(self.block_start) as usize).min(self.block_text.len());
        while let Some((i, c)) = self.char_iter.clone().next() {
            if i >= upto {
                break;
            }
            self.char_iter.next();
            if self.terminators.contains(&c) {
                self.sentence_idx += 1;
            }
        }
        self.sentence_idx
    }
}

/// Collect the non-code prose runs (`(absolute_start, text_slice)` for each [`NodeKind::TEXT`])
/// from `block`'s subtree in document order.
///
/// Traversal is stack-iterative and cycle-safe via a visited guard over the AST node ids, so a
/// byte-valid but cyclic archive cannot loop or blow up. Non-prose subtrees (code, inline code,
/// HTML, math) are skipped along with any descendants.
pub fn collect_non_code_text_runs<'ast>(block: NodeRef<'ast>, out: &mut Vec<(u32, &'ast str)>) {
    let ast = block.ast();
    let mut visited = vec![false; ast.len()];
    if let Some(slot) = visited.get_mut(block.id().0 as usize) {
        *slot = true;
    }
    let mut stack = vec![block];
    while let Some(cur) = stack.pop() {
        match cur.kind() {
            NodeKind::TEXT => {
                out.push((cur.span().start, cur.text()));
                continue;
            }
            NodeKind::CODE
            | NodeKind::INLINE_CODE
            | NodeKind::HTML
            | NodeKind::MATH
            | NodeKind::INLINE_MATH => continue,
            _ => {}
        }
        let start = stack.len();
        for child in cur.children() {
            let idx = child.id().0 as usize;
            if let Some(slot) = visited.get_mut(idx)
                && !*slot
            {
                *slot = true;
                stack.push(child);
            }
        }
        if let Some(tail) = stack.get_mut(start..) {
            tail.reverse();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tzlint_ast::{Ast, Node, NodeId, OptionNodeId, Span};

    #[test]
    fn split_sentences_basic() {
        assert_eq!(split_sentences("Hello. World!"), vec!["Hello.", "World!"]);
        assert_eq!(
            split_sentences("一文目。二文目。"),
            vec!["一文目。", "二文目。"]
        );
        // Trailing remainder with no delimiter is a sentence.
        assert_eq!(split_sentences("no terminator"), vec!["no terminator"]);
        // Leading whitespace is trimmed; empty pieces dropped.
        assert_eq!(split_sentences("a.  b."), vec!["a.", "b."]);
        assert!(split_sentences("").is_empty());
    }

    #[test]
    fn strip_urls_collapses_runs() {
        assert_eq!(
            strip_urls("see https://example.com/a.b here"),
            "see ・ here"
        );
        assert_eq!(strip_urls("（http://x.y）after"), "（・）after");
        // No URL → unchanged.
        assert_eq!(strip_urls("plain text"), "plain text");
        // A bare scheme word that is not http(s) is left alone.
        assert_eq!(strip_urls("ftp://x"), "ftp://x");
    }

    #[test]
    fn char_classes() {
        assert!(is_kanji('漢'));
        assert!(!is_kanji('々')); // iteration mark excluded
        assert!(!is_kanji('あ'));
        assert!(is_halfwidth_kana('ｱ'));
        assert!(is_halfwidth_kana('｡'));
        assert!(!is_halfwidth_kana('ア')); // full-width kana is fine
        assert!(is_fullwidth_alpha('Ａ'));
        assert!(is_fullwidth_alpha('ｚ'));
        assert!(!is_fullwidth_alpha('A'));
    }

    #[test]
    fn japanese_char_classes_and_neighbors() {
        assert!(is_japanese_char('あ'));
        assert!(is_japanese_char('ア'));
        assert!(is_japanese_char('漢'));
        assert!(is_japanese_char('々'));
        assert!(!is_japanese_char('。'));
        assert!(!is_japanese_char('A'));
        assert!(is_japanese_punctuation('、'));
        assert!(is_japanese_punctuation('。'));
        assert!(!is_japanese_punctuation('!'));

        let text = "あA";
        assert_eq!(prev_char(text, 3), Some((0, 'あ')));
        assert_eq!(prev_char(text, 0), None);
        assert_eq!(next_char(text, 3), Some((3, 'A')));
        assert_eq!(next_char(text, 4), None);
        assert_eq!(prev_char(text, 2), None); // not a char boundary
    }

    #[test]
    fn sentence_terminators_canonical_and_custom_kuten() {
        assert!(is_sentence_terminator('。'));
        assert!(is_sentence_terminator('!'));
        assert!(is_sentence_terminator('?'));
        assert!(is_sentence_terminator('！'));
        assert!(is_sentence_terminator('？'));
        assert!(is_sentence_terminator('\n'));
        assert!(!is_sentence_terminator('.'));
        assert!(is_sentence_terminator_with('.', '.'));
        assert!(!is_sentence_terminator_with('。', '.'));
        assert!(is_sentence_terminator_with('！', '.'));
    }

    #[test]
    fn sentence_ranges_include_delimiters_and_trailing_run() {
        let text = "あい。う！\nえ";
        let ranges: Vec<_> = sentence_ranges(text, '。').collect();
        assert_eq!(ranges, vec![(0, 9), (9, 15), (15, 16), (16, 19)]);
        assert!(sentence_ranges("", '。').next().is_none());
        // A terminator at the very end does not yield an empty trailing range.
        let ranges: Vec<_> = sentence_ranges("a。", '。').collect();
        assert_eq!(ranges, vec![(0, 4)]);
        // Consecutive terminators each produce their own non-empty delimiter range.
        let ranges: Vec<_> = sentence_ranges("a。。b", '。').collect();
        assert_eq!(ranges, vec![(0, 4), (4, 7), (7, 8)]);
    }

    #[test]
    fn sentence_cursor_monotone_cjk_and_empty() {
        let text = "あ。い！う\nえ";
        let mut cursor =
            SentenceCursor::with_terminators(text, 100, &CANONICAL_SENTENCE_TERMINATORS);
        assert_eq!(cursor.sentence_of(100), 0);
        assert_eq!(cursor.sentence_of(103), 0); // before the first terminator
        assert_eq!(cursor.sentence_of(106), 1); // after 。
        assert_eq!(cursor.sentence_of(109), 1); // at ！, before it
        assert_eq!(cursor.sentence_of(112), 2); // after ！
        assert_eq!(cursor.sentence_of(115), 2); // at \n
        assert_eq!(cursor.sentence_of(116), 3); // after \n
        assert_eq!(cursor.sentence_of(120), 3); // past the block end clamps

        let mut empty = SentenceCursor::with_terminators("", 50, &CANONICAL_SENTENCE_TERMINATORS);
        assert_eq!(empty.sentence_of(0), 0);
        assert_eq!(empty.sentence_of(999), 0);

        let mut before =
            SentenceCursor::with_terminators("a。", 10, &CANONICAL_SENTENCE_TERMINATORS);
        assert_eq!(before.sentence_of(0), 0); // before block start clamps to block start
        assert_eq!(before.sentence_of(u32::MAX), 1);
        assert_eq!(before.sentence_of(10), 1); // non-monotone query does not rewind
    }

    #[test]
    fn sentence_cursor_supports_custom_terminators() {
        let text = "あ♪い。う";
        let mut cursor = SentenceCursor::with_terminators(text, 0, &['♪']);
        assert_eq!(cursor.sentence_of(6), 1);
        assert_eq!(cursor.sentence_of(text.len() as u32), 1); // 。 is not custom terminator
        let mut canonical =
            SentenceCursor::with_terminators(text, 0, &CANONICAL_SENTENCE_TERMINATORS);
        assert_eq!(canonical.sentence_of(text.len() as u32), 1); // 。 is canonical terminator
    }

    fn test_node(
        kind: NodeKind,
        start: u32,
        end: u32,
        parent: u32,
        first_child: Option<u32>,
        next_sibling: Option<u32>,
    ) -> Node {
        Node {
            kind,
            span: Span::new(start, end),
            parent: NodeId(parent),
            first_child: first_child
                .map_or(OptionNodeId::NONE, |id| OptionNodeId::some(NodeId(id))),
            next_sibling: next_sibling
                .map_or(OptionNodeId::NONE, |id| OptionNodeId::some(NodeId(id))),
        }
    }

    #[test]
    fn collect_non_code_text_runs_nested_and_skips_non_prose() -> Result<(), String> {
        // "A" + "B" + "CODE"(inline code) + "HTML" + "MATH" + "IMATH" + "C" + "BLOCK"(code) + "D"
        let source = "ABCODEHTMLMATHIMATHCBLOCKD";
        let ast = Ast {
            nodes: vec![
                test_node(NodeKind::PARAGRAPH, 0, 26, 0, Some(1), None),
                test_node(NodeKind::TEXT, 0, 1, 0, None, Some(2)),
                test_node(NodeKind::EMPHASIS, 1, 2, 0, Some(3), Some(5)),
                test_node(NodeKind::STRONG, 1, 2, 2, Some(4), None),
                test_node(NodeKind::TEXT, 1, 2, 3, None, None),
                test_node(NodeKind::INLINE_CODE, 2, 6, 0, Some(6), Some(7)),
                test_node(NodeKind::TEXT, 2, 6, 5, None, None),
                test_node(NodeKind::HTML, 6, 10, 0, Some(8), Some(9)),
                test_node(NodeKind::TEXT, 6, 10, 7, None, None),
                test_node(NodeKind::MATH, 10, 14, 0, Some(10), Some(11)),
                test_node(NodeKind::TEXT, 10, 14, 9, None, None),
                test_node(NodeKind::INLINE_MATH, 14, 19, 0, Some(12), Some(13)),
                test_node(NodeKind::TEXT, 14, 19, 11, None, None),
                test_node(NodeKind::TEXT, 19, 20, 0, None, Some(14)),
                test_node(NodeKind::CODE, 20, 25, 0, Some(15), Some(16)),
                test_node(NodeKind::TEXT, 20, 25, 14, None, None),
                test_node(NodeKind::TEXT, 25, 26, 0, None, None),
            ],
            text: source.to_string(),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).map_err(|_| "archive failed".to_string())?;
        let archived = tzlint_ast::access(&bytes).map_err(|_| "access failed".to_string())?;
        let block =
            NodeRef::at(archived, NodeId(0)).ok_or_else(|| "missing block node".to_string())?;
        let mut runs: Vec<(u32, &str)> = Vec::new();
        collect_non_code_text_runs(block, &mut runs);
        assert_eq!(runs, vec![(0, "A"), (1, "B"), (19, "C"), (25, "D")]);
        Ok(())
    }

    #[test]
    fn collect_non_code_text_runs_is_cycle_safe() -> Result<(), String> {
        let ast = Ast {
            nodes: vec![
                test_node(NodeKind::PARAGRAPH, 0, 1, 0, Some(1), None),
                test_node(NodeKind::EMPHASIS, 0, 1, 0, Some(1), Some(0)), // self + parent cycle
            ],
            text: "x".to_string(),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).map_err(|_| "archive failed".to_string())?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok(archived) = tzlint_ast::access(&bytes) else {
                let _ = tx.send(false);
                return;
            };
            let Some(block) = NodeRef::at(archived, NodeId(0)) else {
                let _ = tx.send(false);
                return;
            };
            let mut runs: Vec<(u32, &str)> = Vec::new();
            collect_non_code_text_runs(block, &mut runs);
            let _ = tx.send(runs.is_empty());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
            "collect_non_code_text_runs hung on a cyclic archive"
        );
        Ok(())
    }
}
