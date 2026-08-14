//! Shared, pure helpers for the markdownlint-style (`MD0xx`) rules.
//!
//! These operate on the raw source text plus the frozen AST (`NodeRef` spans), never on parser
//! internals — the markdownlint semantics are re-derived from the source the same way a
//! line-based linter would. No AST, no panics.
//
// The helpers are consumed across the whole markdownlint rule set, which lands in several
// commits; the temporarily-unused ones are silenced until the last batch makes everything live.
#![allow(dead_code)]

use tzlint_ast::NodeKind;
use tzlint_pdk::NodeRef;

/// A precomputed map from byte offsets to 0-based line indices over a source text.
pub struct LineMap<'a> {
    text: &'a str,
    /// Byte offset of the start of each line.
    starts: Vec<usize>,
}

impl<'a> LineMap<'a> {
    /// Build the map for `text`.
    pub fn new(text: &'a str) -> Self {
        let mut starts = vec![0usize];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        LineMap { text, starts }
    }

    /// Number of lines (always at least 1).
    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// The 0-based line containing byte `offset`.
    pub fn line_of(&self, offset: u32) -> usize {
        let offset = offset as usize;
        match self.starts.binary_search(&offset) {
            Ok(line) => line,
            Err(insert) => insert - 1,
        }
    }

    /// The text of 0-based `line` (newline stripped), or `""` when out of range.
    pub fn line(&self, line: usize) -> &'a str {
        let start = match self.starts.get(line) {
            Some(&s) => s,
            None => return "",
        };
        let end = self
            .starts
            .get(line + 1)
            .copied()
            .unwrap_or(self.text.len());
        self.text[start..end].trim_end_matches(['\n', '\r'])
    }

    /// Whether `line` exists and is blank (empty or whitespace-only).
    pub fn is_blank(&self, line: usize) -> bool {
        self.line(line).trim().is_empty()
    }

    /// The byte offset of the start of `line` (0-based), or the text length when out of range.
    pub fn line_start(&self, line: usize) -> usize {
        self.starts.get(line).copied().unwrap_or(self.text.len())
    }
}

/// Whether a line is blank (empty or whitespace-only).
pub fn is_blank_line(line: &str) -> bool {
    line.trim().is_empty()
}

/// The ATX heading level (1–6) of raw heading text, or `None` for setext headings.
pub fn atx_heading_level(text: &str) -> Option<u32> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('#') {
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) {
            return Some(hashes as u32);
        }
    }
    None
}

/// The setext heading level (1 for `=`, 2 for `-`) of raw heading text, or `None`.
pub fn setext_heading_level(text: &str) -> Option<u32> {
    let mut lines = text.lines();
    let _content = lines.next()?;
    let underline = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let underline = underline.trim();
    if !underline.is_empty() && underline.bytes().all(|b| b == b'=') {
        Some(1)
    } else if !underline.is_empty() && underline.bytes().all(|b| b == b'-') {
        Some(2)
    } else {
        None
    }
}

/// The level (1–6) of any heading from its raw text.
pub fn heading_level(text: &str) -> Option<u32> {
    atx_heading_level(text).or_else(|| setext_heading_level(text))
}

/// The style of a heading: `"atx"`, `"atx_closed"` or `"setext"`.
pub fn heading_style(text: &str) -> Option<&'static str> {
    if text.contains('\n') {
        return Some("setext");
    }
    let trimmed = text.trim_end();
    if trimmed.starts_with('#') {
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        let after = &trimmed[hashes..];
        let without_trailing = after.trim_end_matches('#');
        let closed =
            without_trailing.len() < after.len() && without_trailing.ends_with([' ', '\t']);
        return Some(if closed { "atx_closed" } else { "atx" });
    }
    None
}

/// The raw inline content of a heading (markers removed, newlines → spaces, trimmed).
///
/// For ATX headings this is the text between the opening hashes and any closing hashes; for
/// setext headings it is the content line above the underline. Inline markup is preserved as
/// written, matching markdownlint's heading-text semantics.
pub fn heading_inner_text(text: &str) -> String {
    let body = if text.contains('\n') {
        text.lines().next().unwrap_or("")
    } else {
        let trimmed = text.trim_end();
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        let rest = &trimmed[hashes..];
        let rest = rest
            .strip_prefix(' ')
            .or_else(|| rest.strip_prefix('\t'))
            .unwrap_or(rest);
        let without_trailing = rest.trim_end_matches('#');
        if without_trailing.len() < rest.len() && without_trailing.ends_with([' ', '\t']) {
            without_trailing.trim_end_matches([' ', '\t'])
        } else {
            rest
        }
    };
    body.replace('\n', " ").trim().to_string()
}

/// The closing ATX hash run: for `# foo ##` returns `Some((8, 2))` (byte offset + length of the
/// trailing hashes in the trimmed text). `None` when the heading is not closed ATX.
pub fn heading_closing_hashes(text: &str) -> Option<(usize, usize)> {
    if text.contains('\n') {
        return None;
    }
    let trimmed = text.trim_end();
    if !trimmed.starts_with('#') {
        return None;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    let after = &trimmed[hashes..];
    let trailing = after.len() - after.trim_end_matches('#').len();
    if trailing == 0 {
        return None;
    }
    let content = &after[..after.len() - trailing];
    if content.ends_with([' ', '\t']) {
        Some((hashes + content.len(), trailing))
    } else {
        None
    }
}

/// The number of leading whitespace bytes on the first line of `text`.
pub fn leading_ws(text: &str) -> usize {
    text.lines()
        .next()
        .unwrap_or("")
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

/// The first non-whitespace char of the first line of `text` (e.g. a list marker).
pub fn first_non_ws(text: &str) -> Option<char> {
    text.lines()
        .next()
        .unwrap_or("")
        .trim_start()
        .chars()
        .next()
}

/// The marker of a list item: the leading `-`/`+`/`*`/digit of its first line, plus the
/// whitespace count that follows it. Returns `None` when the line is not a list item.
pub fn item_marker(text: &str) -> Option<(char, usize)> {
    let line = text.lines().next().unwrap_or("");
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next()?;
    let len = if marker.is_ascii_digit() {
        let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        let after = &trimmed[digits..];
        let sep = after.chars().next()?;
        if matches!(sep, '.' | ')') {
            digits + sep.len_utf8()
        } else {
            return None;
        }
    } else if matches!(marker, '-' | '+' | '*') {
        marker.len_utf8()
    } else {
        return None;
    };
    let rest = &trimmed[len..];
    if rest.is_empty() || !rest.starts_with([' ', '\t']) {
        return None;
    }
    let spaces = rest
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    Some((trimmed.chars().next().unwrap_or(marker), spaces))
}

/// The numeric prefix of an ordered list item (`1. a` → `1`), or `None`.
pub fn ordered_item_number(text: &str) -> Option<(u32, usize)> {
    let line = text.lines().next().unwrap_or("");
    let trimmed = line.trim_start();
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let sep = trimmed[digits..].chars().next()?;
    if !matches!(sep, '.' | ')') {
        return None;
    }
    let number = trimmed[..digits].parse::<u32>().ok()?;
    Some((number, digits))
}

/// The kind of reference link syntax used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceKind {
    /// `[text][ref]` — a full reference with an explicit label.
    Full,
    /// `[text][]` — a collapsed reference (label = text).
    Collapsed,
    /// `[text]` — a shortcut reference (label = text).
    Shortcut,
}

/// A reference-link hit found by [`find_references`]: the resolved label (the reference label
/// for full references, the text label for collapsed/shortcut ones), its byte span and kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceHit {
    /// Byte offset of the opening `[` (or `![`).
    pub start: usize,
    /// Byte offset just past the final `]`.
    pub end: usize,
    /// The resolved reference label.
    pub label: String,
    /// Whether the label was looked up for this reference.
    pub kind: ReferenceKind,
    /// Whether the syntax was an image (`![…]`).
    pub image: bool,
}

/// Scan `text` for reference-link syntax: `[text][ref]`, `[text][]`, `[text]` and the image
/// forms. A `[text]` is treated as a shortcut only when not followed by `(` (an inline link) or
/// `[` (a full reference) — mirroring the parser, which only keeps undefined references as text.
pub fn find_references(text: &str) -> Vec<ReferenceHit> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find('[') {
        let start = pos + rel;
        let after = &text[start..];
        let image = after.starts_with("![");
        let body_start = start + if image { 2 } else { 1 };
        let body = &text[body_start..];
        let Some(close) = body.find(']') else {
            break;
        };
        let label = &body[..close];
        let after_close = body_start + close + 1;
        let tail = &text[after_close..];
        if let Some(inner) = tail.strip_prefix('[') {
            let Some(c2) = inner.find(']') else {
                break;
            };
            let ref_label = &inner[..c2];
            if ref_label.is_empty() {
                out.push(ReferenceHit {
                    start,
                    end: after_close + c2 + 1,
                    label: label.to_string(),
                    kind: ReferenceKind::Collapsed,
                    image,
                });
            } else {
                out.push(ReferenceHit {
                    start,
                    end: after_close + c2 + 1,
                    label: ref_label.to_string(),
                    kind: ReferenceKind::Full,
                    image,
                });
            }
            pos = after_close + c2 + 1;
            continue;
        }
        if !tail.starts_with('(') {
            out.push(ReferenceHit {
                start,
                end: after_close,
                label: label.to_string(),
                kind: ReferenceKind::Shortcut,
                image,
            });
        }
        pos = after_close;
    }
    out
}

/// A link/image reference definition: its label, destination and the 0-based source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionInfo {
    /// The label (as written).
    pub label: String,
    /// The destination (angle brackets stripped, title dropped).
    pub destination: String,
    /// 0-based line index of the definition in the document.
    pub line: usize,
}

/// Parse the raw text of a reference link/image (`[text][ref]`, `[text][]`, `[text]` or the
/// `![…]` image forms) into the resolved label and its syntax kind.
pub fn parse_reference(text: &str) -> Option<(String, ReferenceKind)> {
    let text = text.trim();
    let rest = text.strip_prefix('!').unwrap_or(text);
    let close1 = rest.find(']')?;
    if !rest.starts_with('[') {
        return None;
    }
    let label = &rest[1..close1];
    let tail = &rest[close1 + 1..];
    if tail.is_empty() {
        return Some((label.to_string(), ReferenceKind::Shortcut));
    }
    if let Some(inner) = tail.strip_prefix('[') {
        let close2 = inner.find(']')? + 1;
        let ref_label = &inner[..close2 - 1];
        if ref_label.is_empty() {
            return Some((label.to_string(), ReferenceKind::Collapsed));
        }
        return Some((ref_label.to_string(), ReferenceKind::Full));
    }
    None
}

/// The label of a link reference definition line (`[label]: url` → `label`), or `None`.
pub fn definition_label(text: &str) -> Option<String> {
    let text = text.trim_start();
    let open = text.find('[')?;
    let close = text[open + 1..].find(']')? + open + 1;
    Some(text[open + 1..close].to_string())
}

/// The destination of a link reference definition line (`[label]: url "title"` → `url`), or `None`.
pub fn definition_destination(text: &str) -> Option<String> {
    let close = text.find(']')?;
    let rest = text[close + 1..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let dest = rest.split_whitespace().next().unwrap_or("");
    let dest = dest
        .strip_prefix('<')
        .and_then(|d| d.strip_suffix('>'))
        .unwrap_or(dest);
    Some(dest.to_string())
}

/// Split the raw text of an inline link/image (`[label](destination)`, `![alt](destination)`)
/// into (label, destination). The destination includes any `"title"` suffix; the closing paren is
/// found by balancing parentheses and honoring quoted strings.
pub fn parse_inline_link(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    let rest = text.strip_prefix('!').unwrap_or(text);
    let open = rest.find('[')?;
    let close = rest[open + 1..].find(']')? + open + 1;
    let label = &rest[open + 1..close];
    let tail = &rest[close + 1..];

    if !tail.starts_with('(') {
        return None;
    }
    let mut depth = 0u32;
    let mut in_quote: Option<char> = None;
    for (i, c) in tail.char_indices() {
        match c {
            '"' | '\'' => {
                if in_quote.is_none() {
                    in_quote = Some(c);
                } else if in_quote == Some(c) {
                    in_quote = None;
                }
            }
            '(' if in_quote.is_none() => depth += 1,
            ')' if in_quote.is_none() => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some((label.to_string(), tail[1..i].to_string()));
                }
            }
            _ => {}
        }
    }
    None
}

/// Collect every link/image reference definition in document order. Returns `(label, destination,
/// line_index)` tuples; labels are case-folded (CommonMark labels are case-insensitive).
pub fn collect_definitions<'ast>(root: NodeRef<'ast>, map: &LineMap<'_>) -> Vec<DefinitionInfo> {
    nodes_of_kind(root, NodeKind::DEFINITION)
        .map(|node| {
            let text = node.text();
            DefinitionInfo {
                label: normalize_label(definition_label(text).unwrap_or_default().as_str()),
                destination: definition_destination(text).unwrap_or_default(),
                line: map.line_of(node.span().start),
            }
        })
        .collect()
}

/// The first HTML tag name in an HTML node's text, or `None`. `close` is true for `</tag>` forms;
/// comments and declarations (`<!--…-->`, `<!DOCTYPE…>`) return `None`.
pub fn html_tag_info(text: &str) -> Option<(String, bool)> {
    let start = text.find('<')?;
    let after = &text[start + 1..];
    let mut chars = after.chars();
    let first = chars.next()?;
    if matches!(first, '!' | '>') {
        return None;
    }
    let mut name = String::new();
    name.push(first);
    name.extend(chars.take_while(|c| !matches!(c, '/' | ' ' | '\t' | '>' | '\n')));
    if name.is_empty() || name == "/" {
        return None;
    }
    let close = name.starts_with('/');
    let name = name.trim_start_matches('/').to_ascii_lowercase();
    Some((name, close))
}

/// Every HTML tag in `text`: `(name, is_closing, start, end)` — the name lowercased, whether the
/// tag is a closing `</tag>` form, and the absolute byte span of the whole `<…>` tag (name + attrs).
/// Comments, declarations (`<!DOCTYPE…>`, `<!--…-->`) and processing instructions are skipped.
pub fn html_tags(text: &str) -> Vec<(String, bool, usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find('<') {
        let start = pos + rel;
        let after = &text[start + 1..];
        if after.starts_with('!') || after.starts_with('?') {
            match after.find('>') {
                Some(i) => pos = start + 1 + i + 1,
                None => break,
            }
            continue;
        }
        let name_end = after
            .find(|c| [' ', '\t', '\n', '/', '>'].contains(&c))
            .unwrap_or(after.len());
        let raw_name = &after[..name_end];
        if raw_name.is_empty() {
            pos = start + 1;
            continue;
        }
        let close = raw_name.starts_with('/');
        let name = raw_name.trim_start_matches('/').to_ascii_lowercase();
        let tag_end = match after.find('>') {
            Some(i) => start + 1 + i,
            None => text.len(),
        };
        out.push((name, close, start, tag_end + 1));
        pos = tag_end + 1;
    }
    out
}

/// Normalize a reference-label or definition-label the way markdownlint does (CommonMark labels
/// are case-insensitive and whitespace-collapsed): lowercase, trim, collapse runs of whitespace.
pub fn normalize_label(label: &str) -> String {
    label
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The display width of `s` — an approximation of npm's `string-width` (used by markdownlint's
/// table rules): East Asian wide/fullwidth characters and emoji count as 2 columns, combining
/// and control characters as 0, ANSI escape sequences are ignored, everything else is 1.
pub fn display_width(s: &str) -> usize {
    let mut width = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Skip ANSI escape sequences: CSI `ESC [ params letter` (the common `\x1b[31m`).
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        width += display_char_width(c);
    }
    width
}

/// The display width of a single char (0, 1 or 2).
fn display_char_width(c: char) -> usize {
    let code = c as u32;
    if c.is_control() {
        return 0;
    }
    // Combining marks (Mn/Mc/Me) are zero-width.
    if (0x0300..=0x036f).contains(&code)
        || (0x1ab0..=0x1aff).contains(&code)
        || (0x1dc0..=0x1dff).contains(&code)
        || (0x20d0..=0x20ff).contains(&code)
        || (0xfe20..=0xfe2f).contains(&code)
    {
        return 0;
    }
    if is_wide_char(code) {
        return 2;
    }
    1
}

/// East Asian Width `W`/`F` (and common emoji) ranges — the chars `string-width` counts as 2.
fn is_wide_char(code: u32) -> bool {
    (0x1100..=0x115f).contains(&code) // Hangul Jamo
        || (0x231a..=0x231b).contains(&code)
        || (0x2e80..=0x303e).contains(&code) // CJK radicals … CJK symbols/punctuation
        || (0x3041..=0x33ff).contains(&code) // Hiragana … CJK compatibility
        || (0x3400..=0x4dbf).contains(&code) // CJK Extension A
        || (0x4e00..=0x9fff).contains(&code) // CJK Unified Ideographs
        || (0xa000..=0xa4cf).contains(&code) // Yi
        || (0xa960..=0xa97f).contains(&code) // Hangul Jamo Extended-A
        || (0xac00..=0xd7a3).contains(&code) // Hangul syllables
        || (0xf900..=0xfaff).contains(&code) // CJK compatibility ideographs
        || (0xfe10..=0xfe19).contains(&code)
        || (0xfe30..=0xfe6b).contains(&code) // CJK compatibility forms
        || (0xff00..=0xff60).contains(&code) // fullwidth forms
        || (0xffe0..=0xffe6).contains(&code)
        || (0x1f300..=0x1faff).contains(&code) // emoji blocks
        || (0x20000..=0x2fffd).contains(&code) // CJK Extension B and later
        || (0x30000..=0x3fffd).contains(&code)
}

/// Whether a link destination is a GitHub line-fragment (`#L10`, `#L10C5-L20C7`) — such
/// fragments are always considered valid by MD051.
pub fn is_line_fragment(fragment: &str) -> bool {
    let Some(rest) = fragment.strip_prefix('#') else {
        return false;
    };
    let mut parts = rest.split('-');
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    if parts.next().is_some() {
        return false;
    }
    let single = |s: &str| -> bool {
        let Some(s) = s.strip_prefix('L') else {
            return false;
        };
        let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        let s = &s[digits..];
        let Some(s) = s.strip_prefix('C') else {
            return s.is_empty();
        };
        let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        digits > 0 && s[digits..].is_empty()
    };
    match second {
        None => single(first),
        Some(second) => single(first) && single(second),
    }
}

/// Percent-encode a string like JavaScript's `encodeURIComponent` (used for GitHub-style heading
/// fragments): everything except `A–Z a–z 0–9 - _ . ! ~ * ' ( )` becomes `%XX`.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The GitHub-style HTML fragment for a heading's inner text: lowercase, drop everything that is
/// not a letter, number, mark, `_`, `-` or space; spaces become `-`; then percent-encode.
pub fn github_heading_fragment(inner: &str) -> String {
    let mut filtered = String::with_capacity(inner.len());
    for c in inner.to_lowercase().chars() {
        if c.is_alphabetic() || c.is_numeric() || matches!(c, '_' | '-' | ' ') {
            filtered.push(c);
        }
    }
    encode_uri_component(&filtered.replace(' ', "-"))
}

/// The default ASCII punctuation set used by markdownlint's emphasis/heading punctuation rules.
pub const ASCII_PUNCTUATION: &str = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";

/// All nodes of the subtree rooted at `root`, in pre-order (document order).
pub fn nodes_in_document_order<'ast>(root: NodeRef<'ast>) -> Vec<NodeRef<'ast>> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        out.push(node);
        let children: Vec<_> = node.children().collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    out
}

/// The nodes of kind `kind` under `root`, in document order.
pub fn nodes_of_kind<'ast>(
    root: NodeRef<'ast>,
    kind: NodeKind,
) -> impl Iterator<Item = NodeRef<'ast>> + 'ast {
    nodes_in_document_order(root)
        .into_iter()
        .filter(move |n| n.kind() == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_map_roundtrips() {
        let map = LineMap::new("# a\n\nbody\n");
        assert_eq!(map.count(), 4); // the trailing newline opens a final empty line
        assert_eq!(map.line(0), "# a");
        assert_eq!(map.line(1), "");
        assert_eq!(map.line(2), "body");
        assert_eq!(map.line(3), "");
        assert_eq!(map.line(4), ""); // out of range reads back as empty
        assert!(map.is_blank(1));
        assert!(!map.is_blank(0));
        assert_eq!(map.line_of(0), 0);
        assert_eq!(map.line_of(4), 1); // the blank line
        assert_eq!(map.line_of(5), 2); // "body"
        assert_eq!(map.line_of(10), 3); // after the trailing newline
    }

    #[test]
    fn heading_helpers() {
        assert_eq!(heading_level("# h"), Some(1));
        assert_eq!(heading_level("### h"), Some(3));
        assert_eq!(heading_level("para\n---"), Some(2));
        assert_eq!(heading_level("para\n==="), Some(1));
        assert_eq!(heading_style("# h"), Some("atx"));
        assert_eq!(heading_style("# h ##"), Some("atx_closed"));
        assert_eq!(heading_style("# h #"), Some("atx_closed"));
        assert_eq!(heading_style("para\n==="), Some("setext"));
        assert_eq!(heading_inner_text("# foo ##"), "foo");
        assert_eq!(heading_inner_text("# foo#"), "foo#");
        assert_eq!(heading_inner_text("para\n==="), "para");
        assert_eq!(heading_closing_hashes("# foo ##"), Some((6, 2)));
        assert_eq!(heading_closing_hashes("# foo"), None);
        assert_eq!(heading_closing_hashes("# foo#"), None);
    }

    #[test]
    fn list_helpers() {
        assert_eq!(item_marker("- a"), Some(('-', 1)));
        assert_eq!(item_marker("  -  a"), Some(('-', 2)));
        assert_eq!(item_marker("1. a"), Some(('1', 1)));
        assert_eq!(item_marker("10) a"), Some(('1', 1)));
        assert_eq!(ordered_item_number("1. a"), Some((1, 1)));
        assert_eq!(ordered_item_number("10) a"), Some((10, 2)));
        assert_eq!(ordered_item_number("- a"), None);
        assert_eq!(leading_ws("  - a"), 2);
    }

    #[test]
    fn reference_and_definition_helpers() {
        assert_eq!(
            parse_reference("[text][ref]"),
            Some(("ref".to_string(), ReferenceKind::Full))
        );
        assert_eq!(
            parse_reference("[text][]"),
            Some(("text".to_string(), ReferenceKind::Collapsed))
        );
        assert_eq!(
            parse_reference("[text]"),
            Some(("text".to_string(), ReferenceKind::Shortcut))
        );
        assert_eq!(
            parse_reference("![img][r]"),
            Some(("r".to_string(), ReferenceKind::Full))
        );
        assert_eq!(definition_label("[r]: https://e.x"), Some("r".to_string()));
        assert_eq!(
            definition_destination("[r]: https://e.x \"title\""),
            Some("https://e.x".to_string())
        );
        assert_eq!(
            parse_inline_link("[text](https://e.x)"),
            Some(("text".to_string(), "https://e.x".to_string()))
        );
        assert_eq!(
            parse_inline_link("![alt](https://e.x/a_(b))"),
            Some(("alt".to_string(), "https://e.x/a_(b)".to_string()))
        );
        assert_eq!(
            parse_inline_link("[text]()"),
            Some(("text".to_string(), "".to_string()))
        );
    }

    #[test]
    fn display_width_counts_wide_chars() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("a  b"), 4);
        assert_eq!(display_width("あ"), 2);
        assert_eq!(display_width("日本語"), 6);
        assert_eq!(display_width("aあ"), 3);
        assert_eq!(display_width("Ａ"), 2); // fullwidth Latin
        assert_eq!(display_width("😀"), 2); // emoji
        assert_eq!(display_width("e\u{301}"), 1); // combining accent is zero-width
        assert_eq!(display_width("\x1b[31mred\x1b[0m"), 3); // ANSI escapes ignored
    }

    #[test]
    fn html_and_fragment_helpers() {
        assert_eq!(html_tag_info("<div>"), Some(("div".to_string(), false)));
        assert_eq!(html_tag_info("</div>"), Some(("div".to_string(), true)));
        assert_eq!(html_tag_info("<br/>"), Some(("br".to_string(), false)));
        assert_eq!(html_tag_info("<!-- c -->"), None);
        assert_eq!(html_tag_info("<!DOCTYPE html>"), None);
        assert_eq!(github_heading_fragment("My Heading!"), "my-heading");
        assert_eq!(
            github_heading_fragment("見出し"),
            "%E8%A6%8B%E5%87%BA%E3%81%97"
        );
    }
}
