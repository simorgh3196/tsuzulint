//! First-party `wasm32` conformance guest for the TsuzuLint plugin ABI.
//!
//! A two-rule pack:
//! 1. `conformance/no-forbidden-word` (options-aware factory, enabled by default) reports
//!    every occurrence of a forbidden word (`FIXME` by default, configurable via
//!    `{"word":"..."}`) inside a `TEXT` node with an absolute byte span and a `FIXED`
//!    replacement.
//! 2. `conformance/no-triple-bang` (static rule, disabled by default) reports every exact
//!    occurrence of `!!!` with a `!` replacement.
//!
//! The compiled module is checked in at
//! `crates/tzlint_plugin_host/tests/fixtures/conformance_plugin.wasm` and drives the
//! end-to-end ABI and golden-vector suite.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

const RULE_ID: &str = "conformance/no-forbidden-word";
const DEFAULT_NEEDLE: &str = "FIXME";
const REPLACEMENT: &str = "FIXED";

const TRIPLE_BANG_RULE_ID: &str = "conformance/no-triple-bang";
const TRIPLE_BANG_PATTERN: &str = "!!!";
const TRIPLE_BANG_REPLACEMENT: &str = "!";
const TRIPLE_BANG_MESSAGE: &str = "triple exclamation mark `!!!`; use `!`";

fn skip_whitespace(bytes: &[u8], pos: &mut usize) {
    while let Some(&byte) = bytes.get(*pos) {
        if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            *pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
}

fn expect_byte(bytes: &[u8], pos: &mut usize, expected: u8) -> Result<(), String> {
    match bytes.get(*pos) {
        Some(&byte) if byte == expected => {
            *pos = pos.saturating_add(1);
            Ok(())
        }
        _ => Err(format!(
            "malformed rule options: expected `{}`",
            char::from(expected)
        )),
    }
}

fn parse_json_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    expect_byte(bytes, pos, b'"')?;
    let mut out = Vec::new();
    loop {
        let Some(&byte) = bytes.get(*pos) else {
            return Err(String::from(
                "malformed rule options: unterminated string literal",
            ));
        };
        *pos = pos.saturating_add(1);
        match byte {
            b'"' => break,
            b'\\' => {
                let Some(&escaped) = bytes.get(*pos) else {
                    return Err(String::from(
                        "malformed rule options: unterminated escape sequence",
                    ));
                };
                *pos = pos.saturating_add(1);
                match escaped {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    _ => {
                        return Err(String::from(
                            "malformed rule options: unsupported escape sequence",
                        ));
                    }
                }
            }
            _ => out.push(byte),
        }
    }
    String::from_utf8(out)
        .map_err(|_| String::from("malformed rule options: string is not valid UTF-8"))
}

fn parse_word_option(options: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = options else {
        return Ok(None);
    };
    let bytes = raw.as_bytes();
    let mut pos = 0usize;
    skip_whitespace(bytes, &mut pos);
    expect_byte(bytes, &mut pos, b'{')?;
    skip_whitespace(bytes, &mut pos);
    let key = parse_json_string(bytes, &mut pos)?;
    if key != "word" {
        return Err(format!("malformed rule options: unsupported key `{key}`"));
    }
    skip_whitespace(bytes, &mut pos);
    expect_byte(bytes, &mut pos, b':')?;
    skip_whitespace(bytes, &mut pos);
    let value = parse_json_string(bytes, &mut pos)?;
    skip_whitespace(bytes, &mut pos);
    expect_byte(bytes, &mut pos, b'}')?;
    skip_whitespace(bytes, &mut pos);
    if pos != bytes.len() {
        return Err(String::from(
            "malformed rule options: trailing characters after object",
        ));
    }
    Ok(Some(value))
}

struct NoForbiddenWord {
    meta: RuleMeta,
    needle: String,
    message: String,
}

impl NoForbiddenWord {
    fn from_options(options: Option<&str>) -> Result<Self, String> {
        let needle = parse_word_option(options)?.unwrap_or_else(|| String::from(DEFAULT_NEEDLE));
        if needle.is_empty() {
            return Err(String::from(
                "malformed rule options: `word` must not be empty",
            ));
        }
        let message = format!("forbidden word `{needle}`; use `{REPLACEMENT}`");
        Ok(Self {
            meta: RuleMeta::new(RULE_ID, Severity::Warning, [NodeKind::TEXT]),
            needle,
            message,
        })
    }

    fn check_node(&self, node: NodeRef<'_>, cx: &mut Context<'_>) {
        let node_span = node.span();
        for (offset, matched) in node.text().match_indices(self.needle.as_str()) {
            let (Ok(offset), Ok(len)) = (u32::try_from(offset), u32::try_from(matched.len()))
            else {
                continue;
            };
            let Some(start) = node_span.start.checked_add(offset) else {
                continue;
            };
            let Some(end) = start.checked_add(len) else {
                continue;
            };
            let span = Span::new(start, end);
            cx.report_with_fixes(span, self.message.clone(), [Fix::replace(span, REPLACEMENT)]);
        }
    }
}

impl Rule for NoForbiddenWord {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        self.check_node(node, cx);
    }
}

struct NoTripleBang {
    meta: RuleMeta,
}

impl NoTripleBang {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new(
                TRIPLE_BANG_RULE_ID,
                Severity::Warning,
                [NodeKind::TEXT],
            ),
        }
    }

    fn check_node(&self, node: NodeRef<'_>, cx: &mut Context<'_>) {
        let node_span = node.span();
        for (offset, matched) in node.text().match_indices(TRIPLE_BANG_PATTERN) {
            let (Ok(offset), Ok(len)) = (u32::try_from(offset), u32::try_from(matched.len()))
            else {
                continue;
            };
            let Some(start) = node_span.start.checked_add(offset) else {
                continue;
            };
            let Some(end) = start.checked_add(len) else {
                continue;
            };
            let span = Span::new(start, end);
            cx.report_with_fixes(
                span,
                TRIPLE_BANG_MESSAGE,
                [Fix::replace(span, TRIPLE_BANG_REPLACEMENT)],
            );
        }
    }
}

impl Rule for NoTripleBang {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        self.check_node(node, cx);
    }
}

tzlint_pdk::export_plugin_pack!(
    version = "0.1.0",
    rules = [
        {
            id = RULE_ID,
            rule_with_options = NoForbiddenWord::from_options,
            description = "Reports `FIXME` occurrences with a `FIXED` replacement.",
        },
        {
            id = TRIPLE_BANG_RULE_ID,
            rule = NoTripleBang::new(),
            description = "Reports `!!!` occurrences with a `!` replacement.",
            default_enabled = false,
        },
    ],
);
