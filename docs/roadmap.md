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
- **M5 — LSP** — **DONE**: full LSP over the shared engine with CLI parity; editing-latency
  strategy (synchronous full reparse with no server-side debounce; block-level incremental
  cache, correctness-gated).
  Shipped: `tzlint_lsp` / `tzlint lsp`, morphology wiring (cached-only startup, non-blocking),
  CLI parity tests, VS Code LSP client (`editors/vscode/`), and plugin diagnostics through the
  shared `lint_document` / `fix` dispatch (completed in M3g). See
  [`embedding.md`](embedding.md#language-server-protocol-lsp).
- **M6 — Registry** — **PLANNED**: migrate the SSRF/security module intact with its tests;
  two-layer trust model (IPv4+IPv6) + authenticated private-repo access.
