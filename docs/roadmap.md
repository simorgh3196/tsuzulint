# Roadmap

Milestones are independently valuable and gated. Browser is a first-class **design**
constraint from day one (the core compiles to `wasm32`, CI builds it); the first
**implementation** is the lean native core.

- **M0 — Bootstrap & encoding spike** — **DONE**: new repo, workspace skeleton, CI (incl. `wasm`
  + `io-guard` + `msrv`), skills, docs templates, LICENSE. Spike: rkyv vs MsgPack vs FlatBuffers
  on the **real** wasmtime path; go/no-go = adopt rkyv only if ≥1.5× over MsgPack on real-path
  throughput, else MsgPack. Record before freezing the ABI. **DONE: rkyv wins ≈11.3× over MsgPack
  (≈4.6× over FlatBuffers) on the real path → GO (rkyv); encoding no longer provisional. See
  [`research/encoding-spike.md`](research/encoding-spike.md).**
- **M1 — Lean core** — **DONE**: `tzlint_ast` (frozen AST), `tzlint_core` (markdown-rs parser +
  mdast→index transform, multi-format config + presets, document-level cache, single-traversal
  engine, position mapper, `io` + `Host` abstraction), Diagnostic/Fix model + autofix,
  `tzlint_rules` starter set, `tzlint_cli` (`lint`/`fix`/`init`/`rules`, text/JSON/SARIF), full
  tests + docs. The earlier `tsuzulint` prototype is an implementation reference only — it has no
  users, so M1 ships no formal migration-parity gate.
- **M2 — Morphology** — **DONE for Japanese (IPADIC)**: language-neutral provider;
  Japanese first; `MorphologyV1` table; dynamic (non-embedded) dictionary provisioning, including
  the built-in default IPADIC descriptor and `tzlint dict fetch` pre-warming; dictionary-version
  cache key. Korean/Chinese remain reserved in the model.
- **M3 — Plugin ABI (native)** — **DONE: shipped and frozen as Plugin ABI v1** — `tzlint_abi`
  transport + calling convention on wasmtime (instance reuse/pooling); `tzlint_pdk`;
  `tzlint_plugin_host`; the additive optional `locale` interface for localized plugin
  diagnostics; ABI golden-byte tests; benchmarks. See
  [`design/abi-spec.md`](design/abi-spec.md), [`design/pdk-stability.md`](design/pdk-stability.md),
  and [`research/plugin-abi-benchmarks.md`](research/plugin-abi-benchmarks.md).
- **M4 — Browser** — **IN PROGRESS**: `tzlint_wasm` core (`lint`, `fix`, `lintDetailed`,
  `parseDictionary`, `registerDictionary`, `registerPlugin`) and the checked plugin bridge have
  shipped. Remaining: npm package publishing and the public playground. Browser/Node plugins
  run via native `WebAssembly.instantiate` and the checked `TZLD` `registerPlugin` bridge (no
  WASM-in-WASM or COOP/COEP required), with dedicated Worker timeout/`terminate()` isolation
  recommended for untrusted plugins (see [`embedding.md`](embedding.md)).
- **M5 — LSP** — **DONE (core LSP)**: full LSP over the shared engine with CLI parity;
  editing-latency baseline is synchronous full reparse with no server-side debounce (a
  correctness-gated block-level incremental cache remains **deferred**; see
  [`embedding.md`](embedding.md#editing-latency-and-incremental-strategy)).
  Shipped: `tzlint_lsp` / `tzlint lsp`, morphology wiring (cached-only startup, non-blocking),
  CLI parity tests, VS Code LSP client (`editors/vscode/`), and plugin diagnostics through the
  shared `lint_document` / `fix` dispatch (completed in M3g). See
  [`embedding.md`](embedding.md#language-server-protocol-lsp).
- **M6 — Registry** — **PLANNED**: migrate the SSRF/security module intact with its tests;
  two-layer trust model (IPv4+IPv6) + authenticated private-repo access.

## Remaining work (0.1.0 & beyond)

### Phase 1 — 0.1.0 release & distribution
- **Prebuilt binaries & release automation:** publish platform archives (Linux/macOS/Windows)
  with `SHA256SUMS` on GitHub Releases and publish `tzlint_cli` / core crates to crates.io.
- **CLI npm wrapper (`tzlint`):** thin Node wrapper downloading the matching release binary for
  `npx tzlint` / `npm install --save-dev tzlint`.
- **VS Code Marketplace publishing:** package and publish `editors/vscode/` with `vsce`.

### Phase 2 — Browser / JS ecosystem (M4 completion)
- **Official `@tsuzulint/wasm` npm package:** TypeScript wrapper over `tzlint_wasm` (`lint`,
  `lintDetailed`, `fix`, `parseDictionary`, `registerPlugin`, automatic IPADIC dictionary fetch
  + IndexedDB/Cache API or Node shared-cache helper, and a `createWorkerLinter()` helper for
  `@textlint/editor`-style workflows).
- **Web playground:** interactive browser demo running `tzlint_wasm` in a Web Worker.

### Phase 3 — Official WASM plugin packs & CJK expansion
- **Japanese rule packs (WASM plugins):** standalone packs for high-demand textlint rules not
  bundled in core (`preset-jtf-style`, `ja-keishikimeishi`, `ja-hiragana-hojodoushi` /
  `ja-hiragana-fukushi`, `prefer-tari-tari`).
- **Chinese & Korean support:** surface typography rule packs (e.g. CJK–Latin spacing, full/half
  punctuation, Korean particle/style rules) plus optional `zh`/`ko` morphological backends and
  hash-pinned dictionary distributions (keeping binaries dictionary-free).
- **Additional input-format processors:** optional in-tree processors beyond Markdown/CSV/TSV
  (e.g. Re:VIEW, AsciiDoc, HTML, plain text) and per-file `overrides` config support.

### Phase 4 — Plugin registry & advanced optimizations (M6+)
- **Plugin registry & remote distribution (M6):** two-layer SSRF trust-list (`allow_private_targets`)
  and origin-scoped tokens for authenticated private plugin/dictionary repositories, plus plugin
  CLI management commands.
- **Optional additive ABI extensions:** optional-morphology metadata in a future additive `TZLD`
  response interface (without modifying frozen `PluginMetaV1`).
- **LSP incremental cache (deferred, correctness-gated):** block-level incremental re-linting
  guaranteed to match full-document diagnostics byte-for-byte.
