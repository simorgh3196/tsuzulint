//! Allocation and peak-live-heap budget gates for the built-in rule set.
//!
//! Uses the same zero-dependency, thread-local `GlobalAlloc` harness as
//! `tzlint_core/tests/alloc_budget.rs`: counters live in const-initialized thread-local cells,
//! allocator hooks use `try_with`, and each thread measures only itself — safe under both
//! `cargo nextest run` and parallel `cargo test --test alloc_budget`.
//!
//! `#![allow(unsafe_code)]` is scoped to this integration-test binary only because
//! `GlobalAlloc` is an unsafe trait; no library code contains hand-written unsafe.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fmt::Write as _;

use tzlint_ast::{ArchivedAst, NodeId, NodeKind};
use tzlint_core::{
    ColumnSelector, ColumnTarget, DelimitedConfig, ParseMode, ProcessorConfig, RegionRules,
    Registry, lint_document,
};
use tzlint_pdk::{Context, DocIndex, NodeRef, Rule, RuleId, Severity};
use tzlint_rules::{BlanksAroundLists, builtin_rules};

// ── Zero-dependency thread-local allocation counter ──────────────────────────────────

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

struct CountingAlloc;

struct ThreadCounters {
    active: Cell<bool>,
    in_hook: Cell<bool>,
    alloc_count: Cell<usize>,
    realloc_count: Cell<usize>,
    total_bytes: Cell<usize>,
    live_bytes: Cell<isize>,
    peak_live_bytes: Cell<usize>,
}

impl ThreadCounters {
    const fn new() -> Self {
        Self {
            active: Cell::new(false),
            in_hook: Cell::new(false),
            alloc_count: Cell::new(0),
            realloc_count: Cell::new(0),
            total_bytes: Cell::new(0),
            live_bytes: Cell::new(0),
            peak_live_bytes: Cell::new(0),
        }
    }
}

thread_local! {
    static COUNTERS: ThreadCounters = const { ThreadCounters::new() };
}

/// Snapshot of the per-thread counters measured across one [`measure`] call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AllocStats {
    alloc_count: usize,
    realloc_count: usize,
    total_bytes: usize,
    live_bytes: isize,
    peak_live_bytes: usize,
}

fn record_alloc(size: usize) {
    let _ = COUNTERS.try_with(|c| {
        if !c.active.get() || c.in_hook.get() {
            return;
        }
        c.in_hook.set(true);
        c.alloc_count.set(c.alloc_count.get().saturating_add(1));
        c.total_bytes.set(c.total_bytes.get().saturating_add(size));
        let live = c.live_bytes.get().saturating_add(size as isize);
        c.live_bytes.set(live);
        if live > 0 {
            let live_usize = live as usize;
            if live_usize > c.peak_live_bytes.get() {
                c.peak_live_bytes.set(live_usize);
            }
        }
        c.in_hook.set(false);
    });
}

fn record_realloc(old_size: usize, new_size: usize) {
    let _ = COUNTERS.try_with(|c| {
        if !c.active.get() || c.in_hook.get() {
            return;
        }
        c.in_hook.set(true);
        c.realloc_count.set(c.realloc_count.get().saturating_add(1));
        c.total_bytes
            .set(c.total_bytes.get().saturating_add(new_size));
        let delta = (new_size as isize).saturating_sub(old_size as isize);
        let live = c.live_bytes.get().saturating_add(delta);
        c.live_bytes.set(live);
        if live > 0 {
            let live_usize = live as usize;
            if live_usize > c.peak_live_bytes.get() {
                c.peak_live_bytes.set(live_usize);
            }
        }
        c.in_hook.set(false);
    });
}

fn record_dealloc(size: usize) {
    let _ = COUNTERS.try_with(|c| {
        if !c.active.get() || c.in_hook.get() {
            return;
        }
        c.in_hook.set(true);
        let live = c.live_bytes.get().saturating_sub(size as isize);
        c.live_bytes.set(live);
        c.in_hook.set(false);
    });
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        record_dealloc(layout.size());
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_realloc(layout.size(), new_size);
        }
        new_ptr
    }
}

/// Deactivates counting on unwind so a failed test cannot poison later measurements.
struct ActiveGuard;

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let _ = COUNTERS.try_with(|c| c.active.set(false));
    }
}

/// Reset the thread-local counters, enable them for `f`, then disable and return `(result, stats)`.
fn measure<T>(f: impl FnOnce() -> T) -> (T, AllocStats) {
    COUNTERS.with(|c| {
        c.in_hook.set(false);
        c.alloc_count.set(0);
        c.realloc_count.set(0);
        c.total_bytes.set(0);
        c.live_bytes.set(0);
        c.peak_live_bytes.set(0);
        c.active.set(true);
    });
    let value = {
        let _guard = ActiveGuard;
        f()
    };
    let stats = COUNTERS.with(|c| {
        c.active.set(false);
        AllocStats {
            alloc_count: c.alloc_count.get(),
            realloc_count: c.realloc_count.get(),
            total_bytes: c.total_bytes.get(),
            live_bytes: c.live_bytes.get(),
            peak_live_bytes: c.peak_live_bytes.get(),
        }
    });
    (value, stats)
}

// ── Fixture builders and helpers ─────────────────────────────────────────────────────

fn non_morphology_rules() -> Vec<Box<dyn Rule>> {
    builtin_rules()
        .into_iter()
        .filter(|rule| !rule.meta().needs_morphology())
        .collect()
}

fn build_deeply_nested_lists(depth: usize) -> String {
    let mut source = String::new();
    for level in 0..depth {
        for _ in 0..level {
            source.push_str("  ");
        }
        source.push_str("- item\n");
    }
    source.push('\n');
    source
}

fn preorder(ast: &ArchivedAst) -> Vec<NodeId> {
    let mut out = Vec::with_capacity(ast.len());
    let Some(root) = NodeRef::root(ast) else {
        return out;
    };
    let mut visited = vec![false; ast.len()];
    if let Some(slot) = visited.get_mut(root.id().0 as usize) {
        *slot = true;
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        out.push(node.id());
        let mut children: Vec<NodeRef<'_>> = node.children().collect();
        children.reverse();
        for child in children {
            if let Some(slot) = visited.get_mut(child.id().0 as usize)
                && !*slot
            {
                *slot = true;
                stack.push(child);
            }
        }
    }
    out
}

fn build_csv_2000_rows() -> String {
    let mut source = String::with_capacity(220 * 1024);
    source.push_str("title,body\n");
    for row in 0..2000 {
        let _ = writeln!(
            source,
            "見出し{row},\"## 見出し{row}\n\n**重要**な本文と *斜体*、[リンク](https://e.x/{row})。\""
        );
    }
    source
}

fn csv_processor_config() -> ProcessorConfig {
    ProcessorConfig {
        delimited: Some(DelimitedConfig {
            delimiter: b',',
            has_header: true,
            columns: vec![
                ColumnTarget {
                    selector: ColumnSelector::Name("title".to_string()),
                    parse_mode: ParseMode::PlainText,
                },
                ColumnTarget {
                    selector: ColumnSelector::Name("body".to_string()),
                    parse_mode: ParseMode::Markdown,
                },
            ],
        }),
    }
}

fn build_japanese_markdown() -> String {
    let mut doc = String::with_capacity(56 * 1024);
    doc.push_str("# ドキュメント性能検証\n\n");
    doc.push_str("これは日本語の文書を対象にした割り当て予算の検証用入力です。\n\n");
    let mut section = 0usize;
    while doc.len() < 50 * 1024 {
        section += 1;
        let _ = writeln!(doc, "## 第{section}節 見出し");
        doc.push('\n');
        doc.push_str("これは日本語の段落です。文章の長さと表記の検査を行います。\n");
        doc.push_str("一文の中で、読点を適切に使いながら、内容を簡潔に記述します。\n\n");
        doc.push_str("### 箇条書き\n\n");
        doc.push_str("- 項目の一つです。\n- 項目の二つです。\n- 項目の三つです。\n\n");
        doc.push_str("### コード例\n\n");
        doc.push_str("```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\n");
        doc.push_str("詳細は [公式サイト](https://example.com/docs) を参照してください。\n\n");
        doc.push_str("| 列A | 列B |\n| --- | --- |\n| 値1 | 値2 |\n\n");
    }
    doc
}

// ── Zero-allocation hot-path gate ────────────────────────────────────────────────────

#[test]
fn node_has_ancestor_and_doc_index_are_zero_alloc() -> Result<(), String> {
    let source = build_deeply_nested_lists(40);
    let ast = tzlint_core::parse(&source).map_err(|e| format!("parse failed: {e}"))?;
    let bytes = tzlint_ast::to_archive(&ast).map_err(|e| format!("archive failed: {e}"))?;
    let archived = tzlint_ast::access(&bytes).map_err(|e| format!("access failed: {e}"))?;
    let order = preorder(archived);
    let list_count = order
        .iter()
        .filter(|&&id| NodeRef::at(archived, id).is_some_and(|node| node.kind() == NodeKind::LIST))
        .count();
    assert!(
        list_count >= 2,
        "fixture must contain nested lists, found {list_count}"
    );

    let doc_index = DocIndex::build(archived, order);
    let root = NodeRef::root(archived).ok_or_else(|| "missing root node".to_string())?;
    let rule = BlanksAroundLists::new();
    // Context/rule setup allocates its RuleId and metadata; build both outside the measured window.
    let mut cx = Context::new(
        archived,
        RuleId::from("blanks-around-lists"),
        Severity::Warning,
    )
    .with_doc_index(&doc_index);

    let (checksum, stats) = measure(|| {
        let mut acc = 0usize;
        for _ in 0..25 {
            // This runs the production `md_util::has_ancestor` parent walk for every LIST node
            // (nested lists short-circuit via the parent chain; the top-level list checks its
            // surrounding blank lines through the shared DocIndex line starts).
            rule.check(root, &mut cx);
            for &id in doc_index.preorder() {
                if let Some(node) = NodeRef::at(archived, id) {
                    acc = acc.wrapping_add(usize::from(node.kind() == NodeKind::LIST));
                }
            }
            for &line_start in doc_index.line_starts() {
                acc = acc.wrapping_add(line_start);
            }
            for &is_code in doc_index.code_lines() {
                acc = acc.wrapping_add(usize::from(is_code));
            }
            if let Some(index) = cx.doc_index() {
                acc = acc.wrapping_add(index.preorder().len());
                acc = acc.wrapping_add(index.line_starts().len());
                acc = acc.wrapping_add(index.code_lines().len());
            }
        }
        acc
    });

    assert!(checksum > 0);
    assert_eq!(stats.alloc_count, 0);
    assert_eq!(stats.realloc_count, 0);
    assert_eq!(stats.total_bytes, 0);
    assert_eq!(stats.live_bytes, 0);
    let diagnostics = cx.into_diagnostics();
    assert!(
        diagnostics.is_empty(),
        "fixture should not emit diagnostics, found {}",
        diagnostics.len()
    );
    Ok(())
}

// ── Peak-live-heap budget gates ──────────────────────────────────────────────────────

#[test]
fn csv_2000_rows_full_rules_peak_live_heap_budget() -> Result<(), String> {
    let source = build_csv_2000_rows();
    assert!(
        source.len() >= 190 * 1024 && source.len() <= 230 * 1024,
        "fixture should be ~200 KiB, got {} bytes",
        source.len()
    );

    let rule_boxes = non_morphology_rules();
    assert!(
        rule_boxes.len() >= 80,
        "expected the full non-morphology built-in rule set, got {}",
        rule_boxes.len()
    );
    let rules = RegionRules::base_only(rule_boxes);
    let registry = Registry::with_builtins();
    let processor_cfg = csv_processor_config();

    let (result, stats) = measure(|| {
        lint_document(
            Some("csv"),
            &source,
            &registry,
            &processor_cfg,
            &rules,
            None,
        )
    });
    let diagnostics = result.map_err(|e| format!("lint_document failed: {e}"))?;
    assert!(!diagnostics.is_empty());

    // Measured dev-build baseline (aarch64-apple-darwin, 2000 rows / 4000 cells, ~200 KiB,
    // all built-in non-morphology rules):
    //   peak_live_bytes = 2_728_032 (~2.60 MiB), alloc_count = 686_066,
    //   realloc_count = 160_029, total_bytes = 213_787_299, live_bytes = 1_928_032,
    //   diagnostics = 10_000.
    // Ceiling: 8 MiB (~3x headroom, ~50x below the historical 417 MiB regression).
    const PEAK_CEILING_BYTES: usize = 8 * 1024 * 1024;
    assert!(
        stats.peak_live_bytes < PEAK_CEILING_BYTES,
        "peak_live_bytes {} exceeded ceiling {} (alloc_count={}, realloc_count={}, total_bytes={})",
        stats.peak_live_bytes,
        PEAK_CEILING_BYTES,
        stats.alloc_count,
        stats.realloc_count,
        stats.total_bytes
    );
    assert!(stats.live_bytes >= 0);
    Ok(())
}

#[test]
fn all_surface_rules_markdown_alloc_budget() -> Result<(), String> {
    let document = build_japanese_markdown();
    assert!(
        document.len() >= 50 * 1024,
        "fixture should be at least ~50 KiB, got {} bytes",
        document.len()
    );

    let rule_boxes = non_morphology_rules();
    assert!(
        rule_boxes.len() >= 80,
        "expected the full non-morphology built-in rule set, got {}",
        rule_boxes.len()
    );
    let rules = RegionRules::base_only(rule_boxes);
    let registry = Registry::with_builtins();
    let processor_cfg = ProcessorConfig::default();

    let (result, stats) = measure(|| {
        lint_document(
            Some("md"),
            &document,
            &registry,
            &processor_cfg,
            &rules,
            None,
        )
    });
    let diagnostics = result.map_err(|e| format!("lint_document failed: {e}"))?;
    assert!(!diagnostics.is_empty());

    // Measured dev-build baseline (aarch64-apple-darwin, 51_528-byte Japanese Markdown,
    // all built-in non-morphology rules):
    //   peak_live_bytes = 9_134_880 (~8.71 MiB), alloc_count = 81_434,
    //   realloc_count = 20_189, total_bytes = 48_800_512, live_bytes = 277_734,
    //   diagnostics = 815.
    // Ceilings: ~3.2x headroom over measured dev values so debug/OS variance cannot flake CI
    // while still catching O(N^2) allocation regressions.
    const PEAK_CEILING_BYTES: usize = 28 * 1024 * 1024;
    const ALLOC_CEILING: usize = 256 * 1024;
    assert!(
        stats.peak_live_bytes < PEAK_CEILING_BYTES,
        "peak_live_bytes {} exceeded ceiling {} (alloc_count={}, realloc_count={})",
        stats.peak_live_bytes,
        PEAK_CEILING_BYTES,
        stats.alloc_count,
        stats.realloc_count
    );
    assert!(
        stats.alloc_count < ALLOC_CEILING,
        "alloc_count {} exceeded ceiling {} (peak_live_bytes={})",
        stats.alloc_count,
        ALLOC_CEILING,
        stats.peak_live_bytes
    );
    assert!(stats.live_bytes >= 0);
    Ok(())
}
