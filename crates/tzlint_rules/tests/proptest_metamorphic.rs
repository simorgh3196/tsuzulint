//! Property-based metamorphic tests for the built-in rule set:
//! - plain Markdown, BOM-prefixed Markdown, and CSV-cell Markdown produce identical diagnostics
//!   once spans are shifted back to the document origin;
//! - autofix is idempotent and preserves a leading BOM;
//! - linting across worker threads matches sequential linting byte-for-byte.

// Integration tests fail loudly on a broken invariant; `unwrap`/`expect` are the vivid way to do
// that and are allowed file-wide because helper functions are outside `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::LazyLock;

use proptest::prelude::*;
use tzlint_core::{
    ColumnSelector, ColumnTarget, DelimitedConfig, ParseMode, ProcessorConfig, RegionRules,
    Registry, lint_document, try_fix,
};
use tzlint_pdk::{Diagnostic, Rule, Severity};

/// Every built-in rule that is enabled by default and does not require a morphology table.
fn default_non_morphology_rules() -> Vec<Box<dyn Rule>> {
    tzlint_rules::builtin_rules()
        .into_iter()
        .filter(|rule| {
            let meta = rule.meta();
            !meta.needs_morphology() && !tzlint_rules::is_default_off(meta.id.as_str())
        })
        .collect()
}

/// Default rules plus a configured `ja-prh` rule so autofix exercises PRH-style literal rewrites.
fn autofix_rules() -> Vec<Box<dyn Rule>> {
    let mut rules = default_non_morphology_rules();
    rules.retain(|rule| rule.meta().id.as_str() != tzlint_rules::rules::ja_prh::ID);
    let options = serde_json::json!({
        "terms": [
            { "expected": "サーバー", "pattern": "サーバ" },
            { "expected": "ウェブ", "patterns": ["ウエブ", "WEB"] },
            { "expected": "ユーザー", "pattern": "ユーザ" },
        ]
    });
    rules.push(
        tzlint_rules::build_rule(tzlint_rules::rules::ja_prh::ID, &options, None)
            .expect("ja-prh is a built-in rule"),
    );
    rules
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(Registry::with_builtins);
static DEFAULT_RULES: LazyLock<RegionRules> =
    LazyLock::new(|| RegionRules::base_only(default_non_morphology_rules()));
static AUTOFIX_RULES: LazyLock<RegionRules> =
    LazyLock::new(|| RegionRules::base_only(autofix_rules()));

/// A non-whitespace content fragment for realistic Markdown/Japanese documents.
fn content_token() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("日本語の文章。".to_string()),
        Just("サーバの設定".to_string()),
        Just("サーバーを使う".to_string()),
        Just("ユーザ".to_string()),
        Just("ユーザー".to_string()),
        Just("ウエブ".to_string()),
        Just("WEB".to_string()),
        Just("あ".to_string()),
        Just("か\u{3099}".to_string()),
        Just("TODO".to_string()),
        Just("*強調*".to_string()),
        Just("_強調_".to_string()),
        Just("**強い**".to_string()),
        Just("[リンク](https://example.com)".to_string()),
        Just("「**重要**」".to_string()),
        Just("\u{200b}あ".to_string()),
    ]
}

/// Punctuation, whitespace, and invisible characters that can follow a content fragment.
fn inline_token() -> impl Strategy<Value = String> {
    prop_oneof![
        5 => content_token(),
        1 => Just("。".to_string()),
        1 => Just("、".to_string()),
        1 => Just("！".to_string()),
        1 => Just("？".to_string()),
        1 => Just(" ".to_string()),
        1 => Just("  ".to_string()),
        1 => Just("\t".to_string()),
        1 => Just("\u{200b}".to_string()),
    ]
}

/// A realistic Markdown/Japanese document with no `"` or `\r`, so an RFC 4180 quoted CSV cell
/// carries the exact document bytes.
fn markdown_doc() -> impl Strategy<Value = String> {
    let line = (
        prop_oneof![
            Just("# "),
            Just("## "),
            Just("- "),
            Just("> "),
            Just("1. "),
            Just(""),
        ],
        content_token(),
        prop::collection::vec(inline_token(), 0..=3),
    )
        .prop_map(|(prefix, first, rest)| format!("{prefix}{first}{}", rest.concat()));
    (prop::collection::vec(line, 1..=4), any::<bool>()).prop_map(|(lines, trailing_newline)| {
        let mut doc = lines.join("\n");
        if trailing_newline {
            doc.push('\n');
        }
        doc
    })
}

/// Sort diagnostics into `(rule_id, severity, relative_start, relative_end)` at the given origin
/// shift, so paths with different byte origins can be compared as multisets.
fn key_multiset(
    diagnostics: &[Diagnostic],
    origin_shift: u32,
) -> Vec<(String, Severity, u32, u32)> {
    let mut keys: Vec<_> = diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic.rule_id.as_str().to_string(),
                diagnostic.severity,
                diagnostic
                    .span
                    .start
                    .checked_sub(origin_shift)
                    .expect("diagnostic span starts before the origin shift"),
                diagnostic
                    .span
                    .end
                    .checked_sub(origin_shift)
                    .expect("diagnostic span ends before the origin shift"),
            )
        })
        .collect();
    keys.sort();
    keys
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn metamorphic_plain_vs_bom_vs_csv_markdown_equivalence(doc in markdown_doc()) {
        let rules = &*DEFAULT_RULES;
        let registry = &*REGISTRY;
        let plain_cfg = ProcessorConfig::default();

        let plain = lint_document(Some("md"), &doc, registry, &plain_cfg, rules, None)
            .expect("plain Markdown parses");

        let bom_doc = format!("\u{feff}{doc}");
        let bom = lint_document(Some("md"), &bom_doc, registry, &plain_cfg, rules, None)
            .expect("BOM-prefixed Markdown parses");

        let csv_prefix = "id,body\n1,\"";
        let csv_source = format!("{csv_prefix}{doc}\"\n");
        let csv_cfg = ProcessorConfig {
            delimited: Some(DelimitedConfig {
                delimiter: b',',
                has_header: true,
                columns: vec![ColumnTarget {
                    selector: ColumnSelector::Name("body".to_string()),
                    parse_mode: ParseMode::Markdown,
                }],
            }),
        };
        let csv = lint_document(Some("csv"), &csv_source, registry, &csv_cfg, rules, None)
            .expect("CSV Markdown cell parses");

        let expected = key_multiset(&plain, 0);
        let bom_keys = key_multiset(&bom, 3);
        let csv_keys = key_multiset(
            &csv,
            u32::try_from(csv_prefix.len()).unwrap(),
        );

        prop_assert_eq!(&bom_keys, &expected, "BOM-prefixed Markdown diverged from plain");
        prop_assert_eq!(&csv_keys, &expected, "CSV Markdown cell diverged from plain");
    }

    #[test]
    fn autofix_is_idempotent_and_preserves_bom(doc in markdown_doc(), with_bom in any::<bool>()) {
        let source = if with_bom {
            format!("\u{feff}{doc}")
        } else {
            doc
        };
        let rules = &*AUTOFIX_RULES;
        let registry = &*REGISTRY;
        let cfg = ProcessorConfig::default();

        let pass1 = try_fix(Some("md"), &source, registry, &cfg, rules, None)
            .expect("autofix pass 1 parses");
        let pass2 = try_fix(Some("md"), &pass1, registry, &cfg, rules, None)
            .expect("autofix pass 2 parses");

        prop_assert_eq!(&pass2, &pass1, "autofix is not idempotent");
        if with_bom {
            prop_assert!(
                pass1.starts_with('\u{feff}'),
                "pass 1 dropped the leading BOM: {:?}",
                pass1
            );
            prop_assert!(
                pass2.starts_with('\u{feff}'),
                "pass 2 dropped the leading BOM: {:?}",
                pass2
            );
        }
    }

    #[test]
    fn parallel_linting_matches_sequential(docs in prop::collection::vec(markdown_doc(), 2..=6)) {
        let rules = &*DEFAULT_RULES;
        let registry = &*REGISTRY;
        let cfg = ProcessorConfig::default();

        let sequential: Vec<Vec<Diagnostic>> = docs
            .iter()
            .map(|doc| {
                lint_document(Some("md"), doc, registry, &cfg, rules, None)
                    .expect("sequential Markdown parses")
            })
            .collect();

        let parallel: Vec<Vec<Diagnostic>> = std::thread::scope(|scope| {
            let handles: Vec<_> = docs
                .iter()
                .map(|doc| {
                    let cfg = &cfg;
                    scope.spawn(move || {
                        lint_document(Some("md"), doc, registry, cfg, rules, None)
                            .expect("parallel Markdown parses")
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("worker thread panicked"))
                .collect()
        });

        prop_assert_eq!(
            &parallel,
            &sequential,
            "parallel diagnostics differed from sequential diagnostics"
        );
    }
}
