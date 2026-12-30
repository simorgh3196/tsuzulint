# Plugin ABI specification

> Status: **shipped and frozen** — `AstCoreV1` (M1a), `MorphologyV1` (M2), and the Plugin ABI
> v1 calling convention, wire layout, and native `wasmtime` host (M3), implemented in
> `tzlint_ast`, `tzlint_abi`, `tzlint_pdk`, and `tzlint_plugin_host`.

- **Frozen `AstCoreV1` (`tzlint_ast`):** each `Node` is the record
  `{ kind, span, parent, first_child, next_sibling }`, archived to a **24-byte**,
  padding-free layout: `kind: u32`, `span: { start: u32, end: u32 }`, `parent: u32`,
  `first_child: u32`, `next_sibling: u32`. Pinned **little-endian** with **32-bit relative
  pointers** (rkyv features `little_endian` + `aligned` + `pointer_width_32`), so one
  archive is byte-identical across hosts and read in place on native (64-bit) and `wasm32`
  (32-bit) alike. `OptionNodeId` is a bare `u32` with `u32::MAX` as the `None` sentinel
  (not `Option<NodeId>`, which would add a discriminant). The `Ast` wire type derives only
  `Archive`/`Serialize` — **no `Deserialize`** — so consumers read `ArchivedAst` in place.
- **`kind` is a forward-compatible open enum (`NodeKind`):** the wire value is a bare
  `u32`, so any value round-trips and checked `rkyv::access` validates a plain integer, not
  a closed variant set. The 34 known kinds (discriminants `0..=33`) map 1:1 onto the
  markdown-rs `mdast::Node` vocabulary; an unknown kind from a newer producer is
  **preserved and treated as opaque** by an older consumer rather than rejected.
  Discriminants are frozen: a new kind appends the next free value and never moves or
  reuses an existing one.
- **Golden-byte lock:** `tzlint_ast`'s `golden_archived_layout_is_frozen` test pins the
  exact archived image of a canonical tree, and `const`-asserts pin the record sizes. Any
  drift — field reorder, endianness/pointer-width change, or an rkyv upgrade that alters
  the layout — fails CI. Re-baselining is a deliberate, major-version act.
- **Additive tables:** `MorphologyV1`, `ReadingsV1`, … keyed by `NodeId` (never by
  extending `Node`), each with an interface version (`requires_interfaces` semver). Adding
  a table never breaks existing rules.
- **Calling convention & exports (`ABI_VERSION = 1`):** the guest module exports `memory`
  and five C ABI functions: `tzlint_abi_version() -> u32`, `tzlint_meta() -> u64`,
  `tzlint_alloc(u32) -> u32`, `tzlint_free(u32, u32)`, and `tzlint_lint(u32, u32) -> u64`.
  A `(ptr, len)` pair is packed into one `u64` with `low 32 = ptr` and `high 32 = len`
  (`tzlint_abi::pack_ptr_len` / `unpack_ptr_len`). Guest allocations returned to the host
  are 16-byte aligned (`GUEST_ALIGN = 16`). `tzlint_pdk::export_plugin!` emits these
  exports for a Rust PDK rule.
- **Interface directory (fixed layout, little-endian, non-rkyv):** a 16-byte header
  (`magic = "TZLD"`, `abi_version`, `entry_count`, `flags = 0`) followed by 32-byte entries
  (`name[16]` ASCII NUL-padded, `ver_major: u16`, `ver_minor: u16`, `off: u32`, `len: u32`,
  `reserved = 0`) and payloads at 16-byte-aligned offsets with zero padding between them.
  Well-known interfaces are `ast-core` v1, `morphology` v1, and `rule-options` v1 (UTF-8
  JSON). `InterfaceDirView::parse` validates the header, names, reserved fields, alignment,
  bounds, duplicates, and payload overlap; interface compatibility checks the major version
  only.
- **Wire envelopes & golden-byte locks:** `PluginMetaV1` (returned by `tzlint_meta`) and
  `LintResponseV1` (returned by `tzlint_lint`) are rkyv records pinned with `little_endian` +
  `aligned` + `pointer_width_32`, deriving `Archive`/`Serialize` only (**no `Deserialize`**).
  `tzlint_abi` pins the archived record sizes and alignments with compile-time assertions and
  golden-byte tests (`PluginMetaV1`, `LintResponseV1`, and the interface directory), and the
  real `wasm32` conformance plugin lives in
  `crates/tzlint_plugin_host/fixtures/conformance-plugin/` with golden vectors in
  `crates/tzlint_plugin_host/tests/conformance.rs`.
- **Native host sandbox & pooling (`tzlint_plugin_host`):** modules instantiate against an
  **empty** `wasmtime::Linker` (no WASI, no host imports). Every guest store runs under
  `SandboxLimits` with defaults `DEFAULT_MAX_FUEL = 50_000_000`,
  `DEFAULT_MAX_MEMORY_BYTES = 64 MiB`, `DEFAULT_MAX_TABLE_ELEMENTS = 10_000`,
  `DEFAULT_TIMEOUT = 5s`, `MAX_META_BYTES = 1 MiB`, and `MAX_RESPONSE_BYTES = 16 MiB`. The
  module is pre-linked once through `wasmtime::InstancePre` and instantiated on the pooling
  allocator (`DEFAULT_POOL_INSTANCES = 32`). The `OnDemand` fallback triggers only when the
  initial `Engine::new` pooling address-space reservation fails; at runtime, concurrency beyond
  `DEFAULT_POOL_INSTANCES` waits on the host's pool semaphore instead of hard-failing. A
  `PluginWorker` reuses host scratch buffers while each lint pass gets fresh, deterministically
  reset guest state.
  See [`plugin-abi-benchmarks.md`](../research/plugin-abi-benchmarks.md) for the dispatch
  measurements.
- **Boundary safety — reads are checked by default.** Every read of bytes the host did
  **not** produce in-process — plugin **output**, an on-disk cache, any external archive —
  goes through the checked `rkyv::access` (bytecheck), so a malformed or adversarial buffer
  is a recoverable `Err`, never UB. This is the default for **all** `Ast` (and additive
  table) reads, and it matches the reading policy of the `AstCoreV1` implementation in
  `tzlint_ast`: its tests read the archive via `rkyv::access`, and the crate contains no
  hand-written `unsafe`.

  The **only** carve-out is `access_unchecked`, permitted strictly under this precondition:
  - **Who may call it:** only a plugin (guest) reading the **host-written `ast-core`
    archive** (the frozen `AstCoreV1` core) that the host handed it for the current file.
    The unchecked carve-out currently covers `ast-core` only; additive tables such as
    `morphology` stay on checked `rkyv::access` via `morphology_checked()`.
  - **What validation stands in for the check:** none is re-run on the guest — the host
    produced those exact bytes in-process with `rkyv::to_bytes` from a valid `Ast`, so the
    layout is correct **by construction**. A corruption there would be a host bug, not
    attacker input; the host's own serialization is the validation.
  - **Which data it covers:** **only** that host-produced `ast-core` payload. It does **not**
    cover additive tables (which stay checked), plugin output, cached archives, or any bytes
    crossing an untrusted boundary — those stay on the checked `rkyv::access` path above.
  - **Why:** it skips an O(N)-per-plugin re-validation of an already-trusted archive.

  Encoding (rkyv) was confirmed by the M0 spike.
