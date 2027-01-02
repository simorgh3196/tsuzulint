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
  are 16-byte aligned (`GUEST_ALIGN = 16`). `tzlint_meta` returns a `"TZLD"` interface
  directory carrying `plugin-meta`; `tzlint_lint` takes a `"TZLD"` request directory and
  returns a `"TZLD"` response directory carrying `lint-response`. `tzlint_pdk::export_plugin!`
  (single-rule shorthand) and `tzlint_pdk::export_plugin_pack!` (multi-rule pack) emit these
  exports for Rust PDK rules.
- **Symmetric `"TZLD"` interface directory (fixed layout, little-endian, non-rkyv):**
  every boundary payload — `tzlint_meta` output, `tzlint_lint` input, and `tzlint_lint`
  output — uses the same framing: a 16-byte header (`magic = "TZLD"`, `abi_version`,
  `entry_count`, `flags = 0`) followed by 32-byte entries (`name[16]` ASCII NUL-padded,
  `ver_major: u16`, `ver_minor: u16`, `off: u32`, `len: u32`, `reserved = 0`) and payloads
  at 16-byte-aligned offsets with zero padding between them. `InterfaceDirView::parse`
  validates the header, names, reserved fields, alignment, bounds, duplicates, and payload
  overlap. All well-known interfaces are v1.0:

  | Direction | Interface | Version | Payload |
  | --- | --- | --- | --- |
  | Request (`tzlint_lint` input) | `ast-core` | 1.0 | `AstCoreV1` |
  | Request (`tzlint_lint` input) | `morphology` | 1.0 | `MorphologyV1`; sent only when at least one active rule in the pack requires it |
  | Request (`tzlint_lint` input) | `run-config` | 1.0 | `RunConfigV1` carrying the active `rule_id`s, each rule's effective `severity`, and optional UTF-8 `options_json` per rule |
  | Request (`tzlint_lint` input) | `locale` | 1.0 | `LocaleV1 { message_language: String }`; additive, sent whenever the host has a non-blank language tag for the run (normal config resolution always resolves a default `"ja"`/`"en"` tag and sends it; omitted when a host API caller passes `None`/blank or an older host does not support it) |
  | Response (`tzlint_meta` output) | `plugin-meta` | 1.0 | `PluginMetaV1` |
  | Response (`tzlint_lint` output) | `lint-response` | 1.0 | `LintResponseV1` |

  **Additive optional `locale` interface:** the host forwards the resolved diagnostic language
  tag through the request directory as `IFACE_LOCALE = "locale"` (major `1`, minor `0`) carrying
  `LocaleV1 { message_language: String }`. The host includes `locale` whenever a non-blank
  language tag is passed to the host API; normal config resolution
  (`Config::resolved_message_language()`) always resolves a default tag (`"ja"` or `"en"`) and
  sends it. The entry is omitted when a host API caller passes `None`/blank, or when an older host
  does not support the interface. It is additive under `ABI_VERSION = 1`, and existing plugins
  continue to work unchanged because older guests ignore unknown `TZLD` entries automatically.
  All existing v1 wire structs (`AstCoreV1`, `MorphologyV1`, `PluginMetaV1`, `RunConfigV1`, and
  `LintResponseV1`) remain permanently frozen; `LocaleV1` is a new additive payload rather than a
  field added to `RunConfigV1`.

  **Forward compatibility works in both directions under `ABI_VERSION = 1`:** older guests
  ignore newer additive request entries (for example `locale`, or a future `lint-context`), and
  older hosts ignore newer additive response entries (for example a future `meta-ext` or
  `diag-ext`).

  **Interface compatibility checks** are deliberately asymmetric by layer:
  - Directory payload readers check `major` only, so a newer minor payload is accepted by
    an older reader.
  - Host `requires_interfaces` validation checks `major == supported_major` **and**
    `minor <= supported_minor`, rejecting plugins that require a newer minor interface
    version than the host supports.
- **Multi-rule WASM plugin packs (`1 .wasm` → `1..=N` rules):** a single `.wasm` module
  may export one rule or an entire multi-rule preset pack. `PluginMetaV1` is
  `{ plugin_version: String, rules: Vec<WireRuleMeta> }`; `rules` must be non-empty and
  every `rule_id` must be unique. Each `WireRuleMeta` carries the per-rule `rule_id`,
  `description`, `default_severity`, `default_enabled: bool` (supporting opt-in /
  default-off plugin rules matching built-in rules), `requires_interfaces`, `node_kinds`,
  and `applicability`.
- **Single AST hand-off & single traversal per `.wasm` pack:** the host passes `ast-core`
  plus `run-config` (listing only the active rules for that file/column, each with its
  resolved `severity` and optional `options_json`) and optional `morphology` (only if at
  least one active rule in the pack requires it). Inside WASM, `tzlint_pdk::guest` builds
  one `DocIndex` and walks the AST once for all active rules in the pack. The host
  validates that every returned `WireDiagnostic.rule_id` belongs to the `active_rules`
  requested for that call, and validates all diagnostic and fix spans against `Ast.text`
  UTF-8 boundaries.
- **Wire envelopes & golden-byte locks:** `PluginMetaV1` (returned by `tzlint_meta`),
  `RunConfigV1` (sent in the `run-config` request entry), `LocaleV1` (sent in the `locale`
  request entry), and `LintResponseV1` (returned by `tzlint_lint`) are rkyv records pinned with
  `little_endian` + `aligned` + `pointer_width_32`, deriving `Archive`/`Serialize` only (**no
  `Deserialize`**). `tzlint_abi` pins the archived record sizes and alignments with compile-time
  assertions and golden-byte tests (`PluginMetaV1`, `RunConfigV1`, `LocaleV1`,
  `LintResponseV1`, and the interface directory), and the real `wasm32` conformance plugin lives in
  `crates/tzlint_plugin_host/fixtures/conformance-plugin/` (`conformance/no-forbidden-word`
  and `conformance/no-triple-bang`) with golden vectors in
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
    `morphology`, `run-config` (`RunConfigV1`), and `locale` (`LocaleV1`) stay on checked
    `rkyv::access` via `morphology_checked()`, `run_config_checked()`
    (`read_untrusted_run_config()`), and `locale_checked()` (`read_untrusted_locale()`).
  - **What validation stands in for the check:** none is re-run on the guest — the host
    produced those exact bytes in-process with `rkyv::to_bytes` from a valid `Ast`, so the
    layout is correct **by construction**. A corruption there would be a host bug, not
    attacker input; the host's own serialization is the validation.
  - **Which data it covers:** **only** that host-produced `ast-core` payload. It does **not**
    cover additive tables (which stay checked), plugin output, cached archives, or any bytes
    crossing an untrusted boundary — those stay on the checked `rkyv::access` path above.
  - **Why:** it skips an O(N)-per-plugin re-validation of an already-trusted archive.

  Encoding (rkyv) was confirmed by the M0 spike.
