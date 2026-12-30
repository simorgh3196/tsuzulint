//! Allocation and peak-live-heap budget gates for `tzlint_core`.
//!
//! The harness is a zero-dependency, thread-local [`GlobalAlloc`] wrapper around
//! [`std::alloc::System`]. Counters live in a `const`-initialized `thread_local!` and are read
//! through `try_with` inside the allocator hooks, so allocations during TLS setup or thread
//! teardown never panic. Each test thread observes only its own allocations, making the suite
//! safe under both `cargo nextest run` (per-test processes) and parallel `cargo test --test
//! alloc_budget` (shared process, many threads).
//!
//! `#![allow(unsafe_code)]` is scoped to this integration-test binary only: implementing
//! `GlobalAlloc` requires `unsafe`, and none of this lives in library code.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use tzlint_ast::morphology::{
    FeatureKey, Lang, MorphologyBuilder, Tagset, TokenAttrs, access_morphology,
    to_archive_morphology,
};
use tzlint_ast::{NodeId, NodeKind, Span};
use tzlint_core::{
    CacheKey, CacheKeyInput, ColumnSelector, ColumnTarget, Config, DelimitedConfig, DocumentCache,
    LineIndex, ParseMode, ProcessorConfig, RegionRules, Registry, document_cache_key,
    is_blocked_ip, lint_document,
};
use tzlint_pdk::{Context, NodeRef, Rule, RuleMeta, Severity};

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

// ── Fixture builders and test rules ───────────────────────────────────────────────────

fn build_line_index_text() -> String {
    let mut text = String::with_capacity(8 * 1024);
    for line in 0..80 {
        let _ = write!(text, "日本語のテキスト😀と English mixed / 行{line}\r\n");
        if line % 10 == 0 {
            text.push_str("第二段落：長い行のテストです。\r\n");
        }
    }
    text
}

struct FlagText {
    meta: RuleMeta,
}

impl FlagText {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new(
                "alloc-budget-flag-text",
                Severity::Warning,
                vec![NodeKind::TEXT],
            ),
        }
    }
}

impl Rule for FlagText {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        cx.report(node.span(), "flagged");
    }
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

// ── Zero-allocation hot-path gates ───────────────────────────────────────────────────

#[test]
fn line_index_lookup_is_zero_alloc() {
    let text = build_line_index_text();
    let index = LineIndex::new(&text);
    let byte_len = u64::try_from(text.len()).unwrap_or(u64::MAX);

    let (checksum, stats) = measure(|| {
        let mut sum = 0u64;
        for step in 0..500u64 {
            let offset = u32::try_from((step * byte_len) / 500).unwrap_or(u32::MAX);
            let (line, column) = index.position(&text, offset);
            let utf16 = index.utf16_column(&text, offset);
            sum = sum.wrapping_add(u64::from(line) + u64::from(column) + u64::from(utf16));
        }
        sum
    });

    assert!(checksum > 0);
    assert_eq!(stats.alloc_count, 0);
    assert_eq!(stats.realloc_count, 0);
    assert_eq!(stats.total_bytes, 0);
    assert_eq!(stats.live_bytes, 0);
}

#[test]
fn morphology_tokens_of_is_zero_alloc() -> Result<(), String> {
    // 500 tokens across 100 nodes (5 per node), stored in one archived MorphologyV1 table.
    let mut builder = MorphologyBuilder::new();
    for node in 0..100u32 {
        for slot in 0..5u32 {
            let surface_index = node * 5 + slot;
            builder.push_token(
                TokenAttrs {
                    node: NodeId(node),
                    surface: Span::new(surface_index, surface_index.saturating_add(1)),
                    lang: Lang::JA,
                    tagset: Tagset::IPADIC,
                    flags: 0,
                },
                Some("よみ"),
                Some("語"),
                &[(FeatureKey::POS, "名詞")],
            );
        }
    }
    let table = builder.finish();
    let bytes = to_archive_morphology(&table).map_err(|e| format!("archive morphology: {e}"))?;
    let archived = access_morphology(&bytes).map_err(|e| format!("access morphology: {e}"))?;

    let (total_tokens, stats) = measure(|| {
        let mut total = 0usize;
        for node in 0..100u32 {
            total += archived.tokens_of(NodeId(node)).count();
        }
        total
    });

    assert_eq!(total_tokens, 500);
    assert_eq!(stats.alloc_count, 0);
    assert_eq!(stats.realloc_count, 0);
    assert_eq!(stats.total_bytes, 0);
    assert_eq!(stats.live_bytes, 0);
    Ok(())
}

#[test]
fn net_is_blocked_ip_is_zero_alloc() {
    let blocked = [
        // Plain IPv4: loopback, private, documentation, multicast.
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)),
        IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
        // Plain IPv6: loopback, unique-local, link-local, documentation.
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1)),
        IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1)),
        // Transition forms: IPv4-mapped, NAT64, 6to4.
        IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x0a00, 0x0001)),
        IpAddr::V6(Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, 0x7f00, 0x0001)),
        IpAddr::V6(Ipv6Addr::new(0x2002, 0x0a00, 0x0001, 0, 0, 0, 0, 0)),
    ];
    let public = [
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)),
    ];

    let (hits, stats) = measure(|| {
        let mut hits = 0usize;
        for _ in 0..100 {
            for ip in blocked.iter().copied() {
                if is_blocked_ip(ip) {
                    hits += 1;
                }
            }
            for ip in public.iter().copied() {
                if is_blocked_ip(ip) {
                    hits += 1;
                }
            }
        }
        hits
    });

    assert_eq!(hits, blocked.len() * 100);
    assert_eq!(stats.alloc_count, 0);
    assert_eq!(stats.realloc_count, 0);
    assert_eq!(stats.total_bytes, 0);
    assert_eq!(stats.live_bytes, 0);
}

#[test]
fn cache_warm_hit_lookup_is_zero_alloc() -> Result<(), String> {
    let config = Config::default();
    let mut keys: Vec<CacheKey> = Vec::with_capacity(4);
    for content in ["alpha", "beta", "gamma", "delta"] {
        let key = document_cache_key(&CacheKeyInput {
            content,
            processor: "md",
            config: &config,
            rule_versions: &[],
            morphology_fingerprint: &[],
        })
        .map_err(|e| format!("build cache key: {e}"))?;
        keys.push(key);
    }
    let hot = keys.last().copied().ok_or_else(|| "no keys".to_string())?;

    let mut cache = DocumentCache::with_capacity(8);
    for key in keys.iter().copied() {
        cache.insert(key, Vec::new());
    }

    let (hits, stats) = measure(|| {
        let mut hits = 0usize;
        for _ in 0..500 {
            if let Some(diagnostics) = cache.get(&hot) {
                hits += 1;
                hits += diagnostics.len();
            }
        }
        hits
    });

    assert_eq!(hits, 500);
    assert_eq!(stats.alloc_count, 0);
    assert_eq!(stats.realloc_count, 0);
    assert_eq!(stats.total_bytes, 0);
    assert_eq!(stats.live_bytes, 0);
    Ok(())
}

// ── Peak-live-heap budget gate ───────────────────────────────────────────────────────

#[test]
fn csv_2000_rows_peak_live_heap_budget() -> Result<(), String> {
    let source = build_csv_2000_rows();
    assert!(
        source.len() >= 190 * 1024 && source.len() <= 230 * 1024,
        "fixture should be ~200 KiB, got {} bytes",
        source.len()
    );

    let registry = Registry::with_builtins();
    let processor_cfg = csv_processor_config();
    let rules = RegionRules::base_only(vec![Box::new(FlagText::new())]);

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
    assert!(
        !diagnostics.is_empty(),
        "fixture should exercise the minimal rule set"
    );

    // Measured dev-build baseline (aarch64-apple-darwin, 2000 rows / 4000 cells, ~200 KiB):
    //   peak_live_bytes = 2_702_720 (~2.58 MiB), alloc_count = 388_026,
    //   realloc_count = 60_049, total_bytes = 157_568_729, live_bytes = 1_422_720.
    // Ceiling: 4 MiB, far below the historical 417 MiB per-cell blowup while leaving generous
    // headroom for debug-build and allocator variance.
    const PEAK_CEILING_BYTES: usize = 4 * 1024 * 1024;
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
