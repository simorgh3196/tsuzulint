//! Shared, pure helpers for the markdownlint-style (`MD0xx`) rules.
//!
//! These operate on the raw source text plus the frozen AST (`NodeRef` spans), never on parser
//! internals — the markdownlint semantics are re-derived from the source the same way a
//! line-based linter would. No AST, no panics.
//
// The helpers are consumed across the whole markdownlint rule set, which lands in several
// commits; the temporarily-unused ones are silenced until the last batch makes everything live.
#![allow(dead_code)]

use std::borrow::Cow;

use tzlint_ast::{ArchivedAst, NodeId, NodeKind};
use tzlint_pdk::{Context, NodeRef};

/// A precomputed map from byte offsets to 0-based line indices over a source text.
pub struct LineMap<'a> {
    text: &'a str,
    /// Byte offset of the start of each line.
    starts: Cow<'a, [usize]>,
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
        LineMap {
            text,
            starts: Cow::Owned(starts),
        }
    }

    /// Build the map for `root`, borrowing the engine's precomputed line starts when `root`
    /// covers the whole document and a [`DocIndex`](tzlint_pdk::DocIndex) was attached.
    pub fn from_context(root: NodeRef<'a>, cx: &Context<'a>) -> Self {
        let text = root.text();
        let covers_document =
            root.span().start == 0 && root.span().end as usize == root.ast().text().len();
        if covers_document && let Some(index) = cx.doc_index() {
            return LineMap {
                text,
                starts: Cow::Borrowed(index.line_starts()),
            };
        }
        LineMap::new(text)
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
        self.text
            .get(start..end)
            .unwrap_or("")
            .trim_end_matches(['\n', '\r'])
    }

    /// Whether `line` exists and is blank (empty or whitespace-only, ignoring any blockquote
    /// container prefix such as `>` or `> >`).
    pub fn is_blank(&self, line: usize) -> bool {
        strip_container_prefix(self.line(line)).trim().is_empty()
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

/// Strip repeated blockquote container prefixes (`>`, `> >`, …) from the start of `line`,
/// including up to three spaces of indent before each `>` and one optional space/tab after
/// it. Leading indentation that is not part of a blockquote prefix is preserved.
pub fn strip_container_prefix(line: &str) -> &str {
    let mut rest = line;
    loop {
        let trimmed = rest.trim_start_matches([' ', '\t']);
        match trimmed.strip_prefix('>') {
            Some(after) => rest = after.strip_prefix([' ', '\t']).unwrap_or(after),
            None => return rest,
        }
    }
}

/// The byte length of the blockquote container prefix at the start of `line` (see
/// [`strip_container_prefix`]).
pub fn container_prefix_len(line: &str) -> usize {
    line.len() - strip_container_prefix(line).len()
}

/// Whether the byte at `idx` in `text` is escaped by an odd run of backslashes immediately
/// before it.
fn is_escaped(text: &str, idx: usize) -> bool {
    let mut count = 0usize;
    let mut i = idx;
    while i > 0 && text.as_bytes().get(i - 1) == Some(&b'\\') {
        count += 1;
        i -= 1;
    }
    count % 2 == 1
}

/// The byte index of the `]` matching the `[` at `open` in `text`, honoring nesting and
/// backslash escapes, or `None` when there is no matching close.
pub fn matching_bracket_close(text: &str, open: usize) -> Option<usize> {
    if !text[open..].starts_with('[') {
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (rel, c) in text[open..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(open + rel);
                }
            }
            _ => {}
        }
    }
    None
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

/// The setext heading level (1 for `=`, 2 for `-`) of raw heading text, or `None`. The
/// underline is the last line; the content may span several lines.
pub fn setext_heading_level(text: &str) -> Option<u32> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 2 {
        return None;
    }
    let underline = lines.last().copied()?;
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
    let trimmed = text.trim_start().trim_end();
    if trimmed.starts_with('#') {
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        let after = trimmed.get(hashes..).unwrap_or("");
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
/// setext headings it is every content line above the underline, joined with spaces. Inline
/// markup is preserved as
/// written, matching markdownlint's heading-text semantics.
pub fn heading_inner_text(text: &str) -> String {
    let body = if text.contains('\n') {
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() >= 2 {
            lines.get(..lines.len() - 1).unwrap_or(&[]).join(" ")
        } else {
            lines.join(" ")
        }
    } else {
        let trimmed = text.trim_start().trim_end();
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        let rest = &trimmed[hashes..];
        let rest = rest
            .strip_prefix(' ')
            .or_else(|| rest.strip_prefix('\t'))
            .unwrap_or(rest);
        let without_trailing = rest.trim_end_matches('#');
        if without_trailing.len() < rest.len() && without_trailing.ends_with([' ', '\t']) {
            without_trailing.trim_end_matches([' ', '\t']).to_string()
        } else {
            rest.to_string()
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
    let trimmed = text.trim_start().trim_end();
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

/// The marker char of a list item (`-`/`+`/`*`/first digit), recognized even for an empty
/// item (`1.`, `-`) with no following space — unlike [`item_marker`], which also measures
/// the spaces after the marker. Lets callers decide ordered vs unordered from an empty
/// first item.
pub fn list_marker_char(text: &str) -> Option<char> {
    let line = text.lines().next().unwrap_or("");
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if first.is_ascii_digit() {
        let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        let sep = trimmed[digits..].chars().next()?;
        if matches!(sep, '.' | ')') {
            let after = &trimmed[digits + sep.len_utf8()..];
            if after.is_empty() || after.starts_with([' ', '\t']) {
                return Some(first);
            }
        }
        return None;
    }
    if matches!(first, '-' | '+' | '*') {
        let after = &trimmed[first.len_utf8()..];
        if after.is_empty() || after.starts_with([' ', '\t']) {
            return Some(first);
        }
    }
    None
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
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(rel) = text[pos..].find('[') else {
            break;
        };
        let bracket = pos + rel;
        if is_escaped(text, bracket) {
            pos = bracket + 1;
            continue;
        }
        let image =
            bracket > 0 && bytes.get(bracket - 1) == Some(&b'!') && !is_escaped(text, bracket - 1);
        let start = if image { bracket - 1 } else { bracket };
        let Some(close) = matching_bracket_close(text, bracket) else {
            break;
        };
        let label = &text[bracket + 1..close];
        let after_close = close + 1;
        let tail = &text[after_close..];
        if tail.starts_with('[') {
            let Some(close2) = matching_bracket_close(text, after_close) else {
                break;
            };
            let ref_label = &text[after_close + 1..close2];
            let (resolved, kind) = if ref_label.is_empty() {
                (label.to_string(), ReferenceKind::Collapsed)
            } else {
                (ref_label.to_string(), ReferenceKind::Full)
            };
            out.push(ReferenceHit {
                start,
                end: close2 + 1,
                label: resolved,
                kind,
                image,
            });
            pos = close2 + 1;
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
    if !rest.starts_with('[') {
        return None;
    }
    let close1 = matching_bracket_close(rest, 0)?;
    let label = &rest[1..close1];
    let tail = &rest[close1 + 1..];
    if tail.is_empty() {
        return Some((label.to_string(), ReferenceKind::Shortcut));
    }
    if tail.starts_with('[') {
        let close2 = matching_bracket_close(tail, 0)?;
        let ref_label = &tail[1..close2];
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
    let close = matching_bracket_close(text, open)?;
    Some(text[open + 1..close].to_string())
}

/// The destination of a link reference definition line (`[label]: url "title"` → `url`), or `None`.
pub fn definition_destination(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    let open = trimmed.find('[')?;
    let close = matching_bracket_close(trimmed, open)?;
    let rest = trimmed[close + 1..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let dest = if let Some(angle) = rest.strip_prefix('<') {
        angle.split('>').next().unwrap_or("")
    } else {
        rest.split_whitespace().next().unwrap_or("")
    };
    Some(dest.to_string())
}

/// The destination part of an inline link's parentheses content: angle brackets stripped and
/// any title dropped (`<a b> "t"` → `a b`, `# "t"` → `#`).
fn link_destination(inner: &str) -> String {
    let trimmed = inner.trim();
    if let Some(angle) = trimmed.strip_prefix('<') {
        angle.split('>').next().unwrap_or("").to_string()
    } else {
        trimmed.split_whitespace().next().unwrap_or("").to_string()
    }
}

/// Split the raw text of an inline link/image (`[label](destination)`, `![alt](destination)`)
/// into (label, destination). The destination has any angle brackets stripped and any
/// `"title"` suffix dropped; the closing paren is found by balancing parentheses and honoring
/// quoted strings.
pub fn parse_inline_link(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    let rest = text.strip_prefix('!').unwrap_or(text);
    let open = rest.find('[')?;
    let close = matching_bracket_close(rest, open)?;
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
                    return Some((label.to_string(), link_destination(&tail[1..i])));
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
        .map(|node| definition_info(node, map))
        .collect()
}

/// Like [`collect_definitions`], but uses the shared [`DocIndex`](tzlint_pdk::DocIndex) from `cx`
/// when present (zero tree re-walk).
pub fn collect_definitions_cx<'ast>(
    root: NodeRef<'ast>,
    map: &LineMap<'_>,
    cx: &Context<'ast>,
) -> Vec<DefinitionInfo> {
    nodes_of_kind_cx(root, NodeKind::DEFINITION, cx)
        .map(|node| definition_info(node, map))
        .collect()
}

fn definition_info(node: NodeRef<'_>, map: &LineMap<'_>) -> DefinitionInfo {
    let text = node.text();
    DefinitionInfo {
        label: normalize_label(definition_label(text).unwrap_or_default().as_str()),
        destination: definition_destination(text).unwrap_or_default(),
        line: map.line_of(node.span().start),
    }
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
        // Comments end at `-->`; a lone `>` inside the comment does not close it.
        if after.starts_with("!--") {
            match after.find("-->") {
                Some(i) => pos = start + 1 + i + 3,
                None => break,
            }
            continue;
        }
        if after.starts_with('!') || after.starts_with('?') {
            match after.find('>') {
                Some(i) => pos = start + 1 + i + 1,
                None => break,
            }
            continue;
        }
        let (close, name_start) = if after.starts_with('/') {
            (true, 1)
        } else {
            (false, 0)
        };
        let name_end = after[name_start..]
            .find(|c| [' ', '\t', '\n', '/', '>'].contains(&c))
            .map(|i| i + name_start)
            .unwrap_or(after.len());
        let raw_name = &after[name_start..name_end];
        if raw_name.is_empty() {
            pos = start + 1;
            continue;
        }
        let name = raw_name.to_ascii_lowercase();
        if name.is_empty() {
            pos = start + 1;
            continue;
        }
        // An unterminated tag (or a `>` that never appears outside quotes) ends the scan;
        // it is not reported and must not drive `pos` past the end of the text.
        let Some(tag_end_rel) = find_tag_end(after) else {
            break;
        };
        let tag_end = start + 1 + tag_end_rel;
        out.push((name, close, start, tag_end + 1));
        pos = tag_end + 1;
    }
    out
}

/// The byte index of the `>` ending a tag that starts at `after` (the text just past `<`),
/// ignoring `>` characters inside single- or double-quoted attribute values.
fn find_tag_end(after: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, b) in after.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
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

/// All nodes of the subtree rooted at `root`, in pre-order (document order). Cycle-safe: a
/// byte-valid but malformed archive whose links revisit a node visits each node once,
/// mirroring the engine's `visited` guard.
pub fn nodes_in_document_order<'ast>(root: NodeRef<'ast>) -> Vec<NodeRef<'ast>> {
    let mut out = Vec::new();
    let mut seen = vec![false; root.ast().len()];
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let idx = node.id().0 as usize;
        if let Some(slot) = seen.get_mut(idx) {
            if *slot {
                continue;
            }
            *slot = true;
        } else {
            continue;
        }
        out.push(node);
        let start = stack.len();
        for child in node.children() {
            stack.push(child);
        }
        if let Some(tail) = stack.get_mut(start..) {
            tail.reverse();
        }
    }
    out
}

/// The ancestors of `node`, nearest first. Cycle-safe (see [`nodes_in_document_order`]).
pub fn ancestors<'ast>(node: NodeRef<'ast>) -> Vec<NodeRef<'ast>> {
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut cur = node.parent();
    while let Some(parent) = cur {
        if !seen.insert(parent.id().0) {
            break;
        }
        out.push(parent);
        cur = parent.parent();
    }
    out
}

/// Whether `node` has an ancestor of kind `kind`. Cycle-safe.
pub fn has_ancestor(node: NodeRef<'_>, kind: NodeKind) -> bool {
    let limit = node.ast().len();
    let mut steps = 0usize;
    let mut cur = node.parent();
    while let Some(parent) = cur {
        if steps >= limit {
            break;
        }
        steps += 1;
        if parent.kind() == kind {
            return true;
        }
        cur = parent.parent();
    }
    false
}

/// Per-line flags for the lines covered by `CODE` nodes in `root` (fenced and indented code
/// blocks), sized to `map.count()`. Line-scanning rules use this to skip code-block bodies.
pub fn code_lines<'ast>(root: NodeRef<'ast>, map: &LineMap<'_>) -> Vec<bool> {
    let mut set = vec![false; map.count()];
    for node in nodes_of_kind(root, NodeKind::CODE) {
        let start = map.line_of(node.span().start);
        let end = map.line_of(node.span().end.saturating_sub(1));
        let hi = end.min(map.count().saturating_sub(1));
        if let Some(slice) = set.get_mut(start..=hi) {
            for slot in slice {
                *slot = true;
            }
        }
    }
    set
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

/// Whether `root` is the document root (the starting point of the engine's shared pre-order).
fn is_document_root(root: NodeRef<'_>) -> bool {
    root.id() == root.ast().root()
}

/// Iterator over document-order nodes, either borrowing the shared pre-order or owning a fresh
/// traversal result.
enum DocumentOrderIter<'ast> {
    Indexed {
        ast: &'ast ArchivedAst,
        ids: &'ast [NodeId],
        pos: usize,
    },
    Owned {
        nodes: std::vec::IntoIter<NodeRef<'ast>>,
    },
}

impl<'ast> Iterator for DocumentOrderIter<'ast> {
    type Item = NodeRef<'ast>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            DocumentOrderIter::Indexed { ast, ids, pos } => {
                while let Some(&id) = ids.get(*pos) {
                    *pos += 1;
                    if let Some(node) = NodeRef::at(ast, id) {
                        return Some(node);
                    }
                }
                None
            }
            DocumentOrderIter::Owned { nodes } => nodes.next(),
        }
    }
}

/// [`nodes_in_document_order`] backed by the engine's shared [`DocIndex`](tzlint_pdk::DocIndex)
/// when `root` is the document root and the context carries one (zero tree re-walk, zero
/// allocation); otherwise falls back to a fresh traversal.
pub fn nodes_in_document_order_cx<'ast>(
    root: NodeRef<'ast>,
    cx: &Context<'ast>,
) -> impl Iterator<Item = NodeRef<'ast>> + 'ast {
    if is_document_root(root)
        && let Some(index) = cx.doc_index()
    {
        DocumentOrderIter::Indexed {
            ast: root.ast(),
            ids: index.preorder(),
            pos: 0,
        }
    } else {
        DocumentOrderIter::Owned {
            nodes: nodes_in_document_order(root).into_iter(),
        }
    }
}

/// [`code_lines`] backed by the engine's shared [`DocIndex`](tzlint_pdk::DocIndex) when `root` is
/// the document root and the context carries one (zero allocation, zero tree re-walk); otherwise
/// falls back to computing the bitmap.
pub fn code_lines_cx<'ast>(
    root: NodeRef<'ast>,
    map: &LineMap<'_>,
    cx: &Context<'ast>,
) -> Cow<'ast, [bool]> {
    if is_document_root(root)
        && let Some(index) = cx.doc_index()
    {
        return Cow::Borrowed(index.code_lines());
    }
    Cow::Owned(code_lines(root, map))
}

/// The nodes of kind `kind` under `root`, in document order, using the shared [`DocIndex`]
/// (tzlint_pdk::DocIndex) from `cx` when present.
pub fn nodes_of_kind_cx<'ast>(
    root: NodeRef<'ast>,
    kind: NodeKind,
    cx: &Context<'ast>,
) -> impl Iterator<Item = NodeRef<'ast>> + 'ast {
    nodes_in_document_order_cx(root, cx).filter(move |n| n.kind() == kind)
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
    fn multiline_setext_headings() {
        assert_eq!(heading_level("first\nsecond\n---"), Some(2));
        assert_eq!(heading_level("first\nsecond\n==="), Some(1));
        assert_eq!(heading_inner_text("first\nsecond\n---"), "first second");
        assert_eq!(
            heading_inner_text("First line\nSecond.\n---"),
            "First line Second."
        );
    }

    #[test]
    fn atx_heading_with_leading_spaces() {
        assert_eq!(heading_style("  # H"), Some("atx"));
        assert_eq!(heading_style("  # H #"), Some("atx_closed"));
        assert_eq!(heading_inner_text("  # H ##"), "H");
        assert_eq!(atx_heading_level("  # H"), heading_level("  # H"));
    }

    #[test]
    fn html_comments_and_quoted_gt() {
        let tags = html_tags("<!-- <b> <i> --><div>");
        let names: Vec<&str> = tags.iter().map(|(n, _, _, _)| n.as_str()).collect();
        assert_eq!(names, ["div"]);
        assert!(html_tags("<!-- > <span> -->").is_empty());
        let text = "<a title=\">\" id=\"target\"></a>";
        let tags = html_tags(text);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].0, "a");
        assert_eq!(tags[0].3, text.find("</a>").unwrap());
        assert_eq!(&text[tags[0].2..tags[0].3], "<a title=\">\" id=\"target\">");
    }

    #[test]
    fn html_unterminated_tag_does_not_panic() {
        assert!(html_tags("<div").is_empty());
        let tags = html_tags("<div>\n<span");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].0, "div");
    }

    #[test]
    fn reference_scanner_spans_and_nesting() {
        let hits = find_references("[a][b]");
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].start, hits[0].end), (0, 6));
        assert_eq!(hits[0].label, "b");
        assert_eq!(hits[0].kind, ReferenceKind::Full);
        let hits = find_references("![a][b]");
        assert_eq!((hits[0].start, hits[0].end, hits[0].image), (0, 7, true));
        let hits = find_references("[a][]");
        assert_eq!((hits[0].start, hits[0].end), (0, 5));
        assert_eq!(hits[0].kind, ReferenceKind::Collapsed);
        let hits = find_references("[a [b] c][r]");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].label, "r");
        assert_eq!(hits[0].end, "[a [b] c][r]".len());
        assert!(find_references("\\[ref]").is_empty());
        let hits = find_references("\\\\[ref]");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].label, "ref");
    }

    #[test]
    fn inline_link_and_reference_parsing() {
        assert_eq!(
            parse_inline_link("[a [b] c](url)"),
            Some(("a [b] c".to_string(), "url".to_string()))
        );
        assert_eq!(
            parse_inline_link("[x](<url>)"),
            Some(("x".to_string(), "url".to_string()))
        );
        assert_eq!(
            parse_inline_link("[x](# \"title\")"),
            Some(("x".to_string(), "#".to_string()))
        );
        assert_eq!(
            parse_inline_link("[x](url \"title\")"),
            Some(("x".to_string(), "url".to_string()))
        );
        assert_eq!(
            parse_reference("[a [b] c][r]"),
            Some(("r".to_string(), ReferenceKind::Full))
        );
        assert_eq!(
            parse_reference("[a [b] c][]"),
            Some(("a [b] c".to_string(), ReferenceKind::Collapsed))
        );
    }

    #[test]
    fn container_prefix_and_blank_lines() {
        assert_eq!(strip_container_prefix("> > | a"), "| a");
        assert_eq!(container_prefix_len("> > | a"), 4);
        assert_eq!(strip_container_prefix("  - a"), "  - a");
        assert_eq!(container_prefix_len("  - a"), 0);
        let map = LineMap::new("> \n> >\ntext\n");
        assert!(map.is_blank(0));
        assert!(map.is_blank(1));
        assert!(!map.is_blank(2));
    }

    #[test]
    fn cyclic_archive_traversal_terminates() {
        use tzlint_ast::{Ast, Node, NodeId, OptionNodeId};
        let ast = Ast {
            nodes: vec![
                Node {
                    kind: NodeKind::ROOT,
                    span: tzlint_ast::Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::PARAGRAPH,
                    span: tzlint_ast::Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(2)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::TEXT,
                    span: tzlint_ast::Span::new(0, 1),
                    parent: NodeId(1),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
            ],
            text: String::from("x"),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();
        let root = NodeRef::root(archived).unwrap();
        let nodes = nodes_in_document_order(root);
        assert_eq!(nodes.len(), 3);
        // Parent-pointer cycle: 1 <-> 2, neither is a LIST ancestor of the other.
        let ast2 = Ast {
            nodes: vec![
                ast.nodes[0].clone(),
                Node {
                    kind: NodeKind::PARAGRAPH,
                    span: tzlint_ast::Span::new(0, 1),
                    parent: NodeId(2),
                    first_child: OptionNodeId::NONE,
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::TEXT,
                    span: tzlint_ast::Span::new(0, 1),
                    parent: NodeId(1),
                    first_child: OptionNodeId::NONE,
                    next_sibling: OptionNodeId::NONE,
                },
            ],
            text: String::from("x"),
            root: NodeId(0),
        };
        let bytes2 = tzlint_ast::to_archive(&ast2).unwrap();
        let archived2 = tzlint_ast::access(&bytes2).unwrap();
        let node1 = NodeRef::at(archived2, NodeId(1)).unwrap();
        assert!(has_ancestor(node1, NodeKind::TEXT));
        assert!(!has_ancestor(node1, NodeKind::LIST));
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
