# Plugin dispatch benchmarks — M3i

> Internal benchmark record for the plugin dispatch path (issue #52): cold compile +
> instantiate, pooled vs on-demand instantiation, reusable `PluginWorker`, and a native
> rule baseline over the same archived `AstCoreV1`. Companion to
> [`encoding-spike.md`](encoding-spike.md); user-facing linter benchmarks live in
> [`../benchmarks.md`](../benchmarks.md).

## Environment & versions

Absolute timings are **machine-, version-, and load-dependent** and are meaningless without
the conditions below. Re-record this table whenever the hardware or toolchain changes; the
dispatch conclusions rest primarily on the ratios and on which costs stay fixed per file.

| | |
| --- | --- |
| Date measured | 2026-12-30 (JST) |
| Hardware | Apple M3 Pro · 11 cores · 36 GB |
| OS | macOS 26.7 (Darwin 25.6.0, arm64) |
| Toolchain | rustc / cargo 1.100.1, `--release` |
| Crates | wasmtime 52.0.1 · rkyv 0.8.18 · wat 1.264.0 |
| Guest | synthetic WAT module (parsed by `wat` in dev/example builds) |
| Harness | `crates/tzlint_plugin_host/examples/bench_plugin.rs` |

## Method

### Fixtures

The harness deterministically generates two Markdown-like index-based `Ast` fixtures with
Japanese + ASCII text, each built from identical 2,048-byte sections (heading, four
paragraphs with emphasis/strong children, list, blockquote, code block, table, thematic
break, HTML filler) so the same document shape scales up in size:

| Fixture | Nodes | Text bytes | AST archive bytes | Heading diagnostics |
| --- | ---: | ---: | ---: | ---: |
| Typical | 501 | 20,480 (20 KiB) | 32,524 | 10 |
| Large | 10,001 | 409,600 (400 KiB) | 649,644 | 200 |

### Guest and native rule

The WAT guest exports the full plugin ABI (`memory`, `tzlint_abi_version`, `tzlint_meta`,
`tzlint_alloc`, `tzlint_free`, `tzlint_lint`). On every lint call it:

1. validates the fixed-layout interface directory and locates the `ast-core` payload,
2. finds the rkyv root at `payload_end - size_of::<ArchivedAst>()`, follows the relative
   pointer to the frozen 24-byte `ArchivedNode` array, and walks **all nodes** in linear
   memory, mixing the node count and every node field (`kind`, `span.start`, `span.end`,
   `parent`, `first_child`, `next_sibling`) into a wrapping checksum,
3. **traps unless** the observed node count and checksum match the host-computed values
   (so a broken zero-copy layout or hand-off fails loudly instead of timing garbage), then
4. returns a pre-encoded `LintResponseV1` with one warning diagnostic per `HEADING` node
   (10 for typical, 200 for large), which the host decodes through the checked untrusted
   response boundary.

The native baseline performs the same traversal and checksum over the same archived
`ArchivedAst` in pure Rust and produces the same `Vec<Diagnostic>` values (rule id,
severity, span, message, fixes). Note that diagnostic *allocations* are not identical:
`native_lint` constructs one `RuleId` and clones its shared `Arc` per diagnostic, whereas
host response decoding calls `RuleId::new` per decoded diagnostic, so that allocation
difference is included in the measured plugin/native ratio. The native baseline does
**not** include parsing, config loading, or any host/guest transport.

### Measured modes

1. **Cold compile + instantiate** — `CompiledPlugin::from_bytes` (compile module, pre-link,
   instantiate once to validate exports/metadata) per call.
2. **On-demand instantiate + lint** — compile once with
   `AllocatorMode::OnDemand`, then time each `lint` call (fresh store/instance per file).
3. **Pooled instantiate + lint** — compile once with `AllocatorMode::Pooling`, then time
   each `lint` call (fresh store/instance from the pooling allocator per file).
4. **Worker reuse + lint** — one `PluginWorker` reused across calls, adding host response
   scratch-buffer reuse on top of the pooled path.
5. **Native baseline** — pure-Rust traversal + diagnostic construction over the same
   archived AST.

Warm-up and measured iterations: cold 1 warm-up / **10** measured; on-demand, pooled, and
worker 3 warm-up / **50** measured; native 10 warm-up / **200** measured. Each row reports
mean and median in microseconds per file; ratios use medians. The default sandbox limits
and the real host path are used (including a fresh store + epoch-watchdog thread per
instantiation). Allocator-mode assertions verify the requested allocator mode was actually
used (pooling did not silently fall back to on-demand).

### Correctness cross-check

Every plugin path (cold, on-demand, pooled, worker) was required to return a `Vec<Diagnostic>`
exactly equal to the native baseline's output **and** the same diagnostic digest; the guest
itself also verified the AST traversal checksum above.

| Fixture | Diagnostics | Diagnostic digest | Guest AST checksum |
| --- | ---: | --- | --- |
| Typical | 10 | `0xe262370612e37cd8` | `0xae737c53` |
| Large | 200 | `0x504dc18e4c17af63` | `0x1606cb41` |

All five paths matched for both fixtures.

## Results (µs per file)

### Typical document (501 nodes · 20 KiB text)

| mode | iterations | mean (µs) | median (µs) |
| --- | ---: | ---: | ---: |
| cold compile + instantiate | 10 | 1191.83 | 1144.98 |
| on-demand instantiate + lint | 50 | 52.60 | 51.81 |
| pooled instantiate + lint | 50 | 43.16 | 42.21 |
| worker reuse + lint | 50 | 43.18 | 41.88 |
| native baseline | 200 | 2.97 | 2.96 |

Ratios (median): cold / pooled = **27.13×** · on-demand / pooled = **1.23×** ·
plugin / native = **14.27×** (pooled) · worker / native = **14.16×**.

### Large document (10,001 nodes · 400 KiB text)

| mode | iterations | mean (µs) | median (µs) |
| --- | ---: | ---: | ---: |
| cold compile + instantiate | 10 | 1184.97 | 1175.31 |
| on-demand instantiate + lint | 50 | 187.41 | 185.81 |
| pooled instantiate + lint | 50 | 197.01 | 187.46 |
| worker reuse + lint | 50 | 188.79 | 187.98 |
| native baseline | 200 | 53.97 | 53.54 |

Ratios (median): cold / pooled = **6.27×** · on-demand / pooled = **0.99×** ·
plugin / native = **3.50×** (pooled) · worker / native = **3.51×**.

## Findings

- **Compile once per plugin, never per file.** Cold compile + instantiate is ~1.14 ms on
  typical and ~1.18 ms on large — **27×** and **6.3×** the pooled per-file lint cost. The
  absolute is dominated by Wasmtime compilation (and includes WAT parsing from the synthetic
  source), so sharing one `Arc<CompiledPlugin>` across workers is mandatory.
- **Pooling (M3f) removes a fixed per-instantiation cost, most visible on small documents.**
  On the typical document pooling saves ~9.6 µs per file (51.81 → 42.21 µs, **1.23×**). On
  the large document the fixed instantiation cost is small relative to the ~180 µs traversal
  and response work, so on-demand and pooled medians are within run-to-run noise (**0.99×**).
- **`PluginWorker` scratch reuse is second-order.** Median worker vs pooled is ~0.8% lower on
  typical (42.21 → 41.88 µs) and within noise on large (187.46 → 187.98 µs). Reusing the
  worker still costs nothing extra and removes per-call scratch allocations, but the dominant
  variable cost is the fresh guest instance plus the guest/native AST walk.
- **The plugin hand-off has both fixed per-file overhead and input-scaled dispatch work.**
  Plugin vs native is **14.3×** on typical (42.21 vs 2.96 µs) and **3.50×** on large
  (187.46 vs 53.54 µs). The ratio shrinks as the document grows because fixed per-call host
  work (store creation, epoch-watchdog thread, instantiation, directory framing) dominates
  small files; on large files, the end-to-end plugin dispatch path (which includes copying
  the AST directory into linear memory, guest traversal, and checked response decoding — not
  timed separately here) is **3.50×** the pure-Rust native baseline over the same archived
  bytes.

## Caveats

- **Synthetic WAT guest, not a full Rust-compiled PDK plugin.** The WAT guest is deliberately
  dependency-free and deterministic so the harness needs no new crates; a real Rust plugin
  compiled to `wasm32` will have different leaf-rule work and codegen. The ratios measure the
  dispatch/ABI seam, not a specific production rule.
- **Cold compile uses WAT text input.** In this example build `CompiledPlugin::from_bytes`
  receives WAT source, so cold-compile timing includes WAT parsing; production prebuilt
  `.wasm` bytes will compile faster. The ratio vs pooled lint remains the relevant signal.
- **Native baseline is traversal + diagnostic construction only.** It excludes Markdown
  parsing, config resolution, rule scheduling, and output formatting, so it is an upper-bound
  comparison for the plugin dispatch seam, not an end-to-end linter benchmark.
- **Single machine, shared load, machine-dependent absolutes.** Medians over 10–200 samples
  were stable enough to separate the large effects, but sub-microsecond deltas (worker vs
  pooled on large) are within noise and should not be over-interpreted. Re-measure on any
  hardware, OS, or runtime upgrade.
- **Current host path includes per-store epoch watchdog thread spawn/join.** Both pooled and
  on-demand measurements exercise the real `CompiledPlugin::lint` code path, including that
  safety mechanism; native baseline does not.

## Reproduce

```sh
cargo run --release -p tzlint_plugin_host --example bench_plugin
```

The example prints both fixture summaries, correctness digests, Markdown result tables, and
the ratios above; it exits non-zero if any mode disagrees with the native baseline or if the
guest checksum check fails.
