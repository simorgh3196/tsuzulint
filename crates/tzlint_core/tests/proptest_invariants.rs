//! Property-based invariant tests for `tzlint_core`'s parsing, position, fix, untrusted
//! binary-decoder, SSRF, and delimited-processor boundaries.
//!
//! Each property uses a fixed 64-case budget so the suite stays fast in debug mode while still
//! exercising arbitrary UTF-8, hostile byte buffers, and RFC 4180 quoting.

// Integration tests fail loudly on a broken invariant; `unwrap`/`expect` are the vivid way to do
// that and are allowed file-wide because helper functions are outside `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use proptest::prelude::*;
use tzlint_ast::Span;
use tzlint_core::{
    DelimitedProcessor, LineIndex, Parsed, Processor, ProcessorConfig, apply_fixes, is_blocked_ip,
    parse, validate_dictionary_url,
};
use tzlint_pdk::{Diagnostic, Fix, Severity};

/// A single token used to assemble mixed UTF-8 text: ASCII, Markdown syntax, line endings,
/// Japanese prose, astral-plane emoji, BOM, NUL, and arbitrary Unicode scalar values.
fn text_token() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("# ".to_string()),
        Just("*".to_string()),
        Just("_".to_string()),
        Just("`".to_string()),
        Just("**".to_string()),
        Just("> ".to_string()),
        Just("- ".to_string()),
        Just("[".to_string()),
        Just("]".to_string()),
        Just("(".to_string()),
        Just(")".to_string()),
        Just("|".to_string()),
        Just("~".to_string()),
        Just("\r\n".to_string()),
        Just("\n".to_string()),
        Just("日本語のテキスト。".to_string()),
        Just("ひらがなカタカナ漢字".to_string()),
        Just("😀".to_string()),
        Just("\u{feff}".to_string()),
        Just("\0".to_string()),
        any::<char>().prop_map(|c| c.to_string()),
    ]
}

/// Mixed arbitrary UTF-8 text built from [`text_token`] fragments.
fn mixed_text() -> impl Strategy<Value = String> {
    prop::collection::vec(text_token(), 0..48).prop_map(|parts| parts.concat())
}

/// Markdown-heavy text, plus shallow and over-limit block-container nesting.
fn markdown_heavy_text() -> impl Strategy<Value = String> {
    prop_oneof![
        8 => prop::collection::vec(text_token(), 0..64).prop_map(|parts| parts.concat()),
        1 => (0usize..80).prop_map(|n| "> ".repeat(n)),
        1 => (0usize..80).prop_map(|n| format!("{}- x", "  ".repeat(n))),
        1 => Just("> ".repeat(1200)),
    ]
}

fn clamp_to_char_boundary(text: &str, offset: u32) -> usize {
    let mut end = (offset as usize).min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// First line index (0-based) after the last newline before `pos` and the 1-based UTF-16 column.
fn expected_line_and_utf16(text: &str, pos: usize) -> (u32, u32) {
    let prefix = text.get(..pos).expect("pos must be a valid UTF-8 boundary");
    let line = u32::try_from(prefix.bytes().filter(|&b| b == b'\n').count()).unwrap() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |i| i + 1);
    let units: usize = text
        .get(line_start..pos)
        .expect("line_start..pos must be a valid UTF-8 range")
        .chars()
        .map(char::len_utf16)
        .sum();
    (line, u32::try_from(units).unwrap() + 1)
}

fn offset_strategy(len: u32) -> impl Strategy<Value = u32> {
    prop_oneof![
        6 => 0..=len.saturating_add(4),
        1 => any::<u32>(),
        1 => Just(u32::MAX),
    ]
}

fn line_index_case() -> impl Strategy<Value = (String, Vec<u32>)> {
    mixed_text().prop_flat_map(|text| {
        let len = u32::try_from(text.len()).unwrap();
        let offsets = prop::collection::vec(offset_strategy(len), 0..=24);
        (Just(text), offsets)
    })
}

fn replacement_strategy() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("x".to_string()),
        Just("日本語".to_string()),
        mixed_text(),
    ]
}

fn fixes_case() -> impl Strategy<Value = (String, Vec<Fix>)> {
    mixed_text().prop_flat_map(|source| {
        let len = u32::try_from(source.len()).unwrap();
        let span = prop_oneof![
            6 => (0..=len.saturating_add(6), 0..=len.saturating_add(6)),
            2 => (any::<u32>(), any::<u32>()),
            1 => (Just(u32::MAX), Just(u32::MAX)),
        ];
        let fixes =
            prop::collection::vec((span, replacement_strategy()), 0..=12).prop_map(|items| {
                items
                    .into_iter()
                    .map(|((start, end), replacement)| {
                        Fix::replace(Span::new(start, end), replacement)
                    })
                    .collect::<Vec<_>>()
            });
        (Just(source), fixes)
    })
}

fn v4_strategy() -> impl Strategy<Value = Ipv4Addr> {
    (any::<u8>(), any::<u8>(), any::<u8>(), any::<u8>())
        .prop_map(|(a, b, c, d)| Ipv4Addr::new(a, b, c, d))
}

fn url_string() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => mixed_text(),
        1 => (
            prop::sample::select(vec![
                "https://",
                "http://",
                "https://user@",
                "https://[::1]/",
                "https://[64:ff9b::7f00:1]/",
            ]),
            mixed_text(),
        )
            .prop_map(|(prefix, rest)| format!("{prefix}{rest}")),
    ]
}

fn csv_cell() -> impl Strategy<Value = String> {
    prop::collection::vec(text_token(), 0..=12).prop_map(|parts| parts.concat())
}

fn csv_field(cell: &str, delimiter: u8) -> String {
    let delimiter_char = char::from(delimiter);
    let needs_quote = cell.contains(delimiter_char)
        || cell.contains('"')
        || cell.contains('\n')
        || cell.contains('\r');
    if !needs_quote {
        return cell.to_string();
    }
    let mut out = String::with_capacity(cell.len() + 2);
    out.push('"');
    for ch in cell.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn csv_case() -> impl Strategy<Value = (String, ProcessorConfig)> {
    (
        prop::sample::select(vec![b',', b'\t', b';', b'|']),
        any::<bool>(),
        any::<bool>(),
        prop::collection::vec(prop::collection::vec(csv_cell(), 1..=3), 2..=5),
    )
        .prop_map(|(delimiter, leading_bom, has_header, rows)| {
            let mut source = String::new();
            if leading_bom {
                source.push('\u{feff}');
            }
            for (row_index, row) in rows.iter().enumerate() {
                if row_index > 0 {
                    source.push('\n');
                }
                for (cell_index, cell) in row.iter().enumerate() {
                    if cell_index > 0 {
                        source.push(char::from(delimiter));
                    }
                    source.push_str(&csv_field(cell, delimiter));
                }
            }
            source.push('\n');
            let cfg = ProcessorConfig {
                delimited: Some(tzlint_core::DelimitedConfig {
                    delimiter,
                    has_header,
                    columns: vec![
                        tzlint_core::ColumnTarget {
                            selector: tzlint_core::ColumnSelector::Index(1),
                            parse_mode: tzlint_core::ParseMode::Markdown,
                        },
                        tzlint_core::ColumnTarget {
                            selector: tzlint_core::ColumnSelector::Index(2),
                            parse_mode: tzlint_core::ParseMode::PlainText,
                        },
                    ],
                }),
            };
            (source, cfg)
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn parse_never_panics_and_emits_valid_utf8_spans(source in markdown_heavy_text()) {
        if let Ok(ast) = parse(&source) {
            for node in &ast.nodes {
                prop_assert!(
                    node.span.start <= node.span.end,
                    "inverted span {:?} in node {:?}",
                    node.span,
                    node.kind
                );
                prop_assert!(
                    (node.span.end as usize) <= ast.text.len(),
                    "span {:?} exceeds text length {}",
                    node.span,
                    ast.text.len()
                );
                prop_assert!(
                    ast.text.is_char_boundary(node.span.start as usize),
                    "span start {} is not a char boundary",
                    node.span.start
                );
                prop_assert!(
                    ast.text.is_char_boundary(node.span.end as usize),
                    "span end {} is not a char boundary",
                    node.span.end
                );
            }
        }
    }

    #[test]
    fn line_index_is_monotonic_and_utf16_matches((text, offsets) in line_index_case()) {
        let index = LineIndex::new(&text);
        let mut previous_line = 0u32;
        for offset in 0..=u32::try_from(text.len()).unwrap() {
            let (line, _) = index.position(&text, offset);
            let utf16 = index.utf16_column(&text, offset);
            prop_assert!(
                line >= previous_line,
                "line number went backwards at byte {}: {} < {}",
                offset,
                line,
                previous_line
            );
            previous_line = line;
            let clamped = clamp_to_char_boundary(&text, offset);
            let (expected_line, expected_utf16) = expected_line_and_utf16(&text, clamped);
            prop_assert_eq!(line, expected_line);
            prop_assert_eq!(utf16, expected_utf16);
        }

        for offset in offsets {
            let (line, _) = index.position(&text, offset);
            let utf16 = index.utf16_column(&text, offset);
            prop_assert!(line >= 1);
            prop_assert!(utf16 >= 1);
            let clamped = clamp_to_char_boundary(&text, offset);
            let (expected_line, expected_utf16) = expected_line_and_utf16(&text, clamped);
            prop_assert_eq!(line, expected_line);
            prop_assert_eq!(utf16, expected_utf16);
        }
    }

    #[test]
    fn apply_fixes_never_panics_and_preserves_utf8((source, fixes) in fixes_case()) {
        let total = fixes.len();
        let diagnostics: Vec<Diagnostic> = fixes
            .into_iter()
            .map(|fix| {
                Diagnostic::new("proptest", Severity::Warning, fix.span, "message")
                    .with_fix(fix)
            })
            .collect();
        let pass = apply_fixes(&source, &diagnostics);
        prop_assert!(std::str::from_utf8(pass.output.as_bytes()).is_ok());
        prop_assert_eq!(pass.applied + pass.deferred, total);
    }

    #[test]
    fn untrusted_binary_decoders_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..=512)) {
        let _ = tzlint_core::dict::container::parse(&bytes);
        // These are the checked `rkyv::access::<ArchivedAst, Error>` and
        // `rkyv::access::<ArchivedMorphologyV1, Error>` bridge calls for the frozen tables.
        let _: Result<&tzlint_ast::ArchivedAst, _> = tzlint_ast::access(&bytes);
        let _: Result<&tzlint_ast::morphology::ArchivedMorphologyV1, _> =
            tzlint_ast::morphology::access_morphology(&bytes);
    }

    #[test]
    fn ssrf_ipv4_ipv6_transition_forms_consistent((v4, url) in (v4_strategy(), url_string())) {
        let [a, b, c, d] = v4.octets();
        let hi = (u16::from(a) << 8) | u16::from(b);
        let lo = (u16::from(c) << 8) | u16::from(d);
        // Teredo (2001:0000::/32) is blocked as a whole prefix, with the embedded IPv4 in either
        // the server position (segs[2..=3]) or the client position (segs[6..=7], XOR 0xffff).
        let teredo_forms = [
            Ipv6Addr::new(0x2001, 0x0000, hi, lo, 0, 0, 0x0808, 0x0808),
            Ipv6Addr::new(0x2001, 0x0000, 0x0808, 0x0808, 0, 0, hi ^ 0xffff, lo ^ 0xffff),
        ];
        for form in teredo_forms {
            prop_assert!(
                is_blocked_ip(IpAddr::V6(form)),
                "Teredo transition form {} must always be blocked",
                form
            );
        }
        if is_blocked_ip(IpAddr::V4(v4)) {
            let forms = [
                // IPv4-mapped ::ffff:a.b.c.d
                Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, hi, lo),
                // IPv4-compatible ::a.b.c.d
                Ipv6Addr::new(0, 0, 0, 0, 0, 0, hi, lo),
                // IPv4-translated ::ffff:0:a.b.c.d
                Ipv6Addr::new(0, 0, 0, 0, 0xffff, 0, hi, lo),
                // NAT64 well-known prefix 64:ff9b::a.b.c.d
                Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, hi, lo),
                // 6to4 2002:aabb:ccdd::1
                Ipv6Addr::new(0x2002, hi, lo, 0, 0, 0, 0, 1),
            ];
            for form in forms {
                prop_assert!(
                    is_blocked_ip(IpAddr::V6(form)),
                    "blocked IPv4 {} has unblocked transition form {}",
                    v4,
                    form
                );
            }
        }
        let _ = validate_dictionary_url(&url);
    }

    #[test]
    fn csv_processor_spans_are_in_bounds_and_utf8_safe((source, cfg) in csv_case()) {
        let processor = DelimitedProcessor::csv();
        let parsed = processor.parse(&source, &cfg).expect("valid CSV should parse");
        let Parsed::Regions(regions) = parsed else {
            return Err(TestCaseError::fail("delimited processor must return regions"));
        };
        for region in regions {
            prop_assert_eq!(region.tag.kind, Some("column"));
            for span in &region.slices {
                prop_assert!(span.start <= span.end);
                prop_assert!((span.end as usize) <= source.len());
                prop_assert!(source.is_char_boundary(span.start as usize));
                prop_assert!(source.is_char_boundary(span.end as usize));
                prop_assert!(source.get(span.start as usize..span.end as usize).is_some());
            }
        }
    }
}
