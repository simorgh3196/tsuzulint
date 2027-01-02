# Security model

TsuzuLint treats files, downloaded dictionaries, local plugins, and untrusted WASM execution as boundary
inputs. The controls below are shipped; see [`design/abi-spec.md`](design/abi-spec.md),
[`morphology.md`](morphology.md), and [`embedding.md`](embedding.md) for the full contracts.

- **Centralized I/O (`tzlint_core::io`):** all boundary I/O goes through the shared `io` module
  (one bounded `read_with_limit` — `Read::take(max + 1)`, no metadata-then-read TOCTOU — plus one
  atomic-write helper); raw `fs`/network calls elsewhere are forbidden and enforced by clippy and
  the CI `io-guard` job.
- **Atomic writes:** temp file (`O_CREAT | O_EXCL`, mode `0600`) + fsync + rename + parent-dir
  fsync; used by the persistent cache and `tzlint fix`.
- **Dictionary and plugin integrity:** configured/downloaded `.dict.zst` dictionaries are always
  verified against a BLAKE3 pin before use (a wrong pin is an error, never a panic), and the pin
  is part of the cache key. Local `.wasm` plugins are verified against their BLAKE3 `pin` when
  configured; shorthand path-only plugin entries without a `pin` are loaded without a hash check,
  so specify a `pin` whenever tamper detection is required. Dictionary URL downloads are
  HTTPS-only and SSRF-guarded:
  - always-on dangerous-target blocking over **IPv4 and IPv6** (loopback, unspecified, link-local
    including cloud metadata, private ranges) with transition-form unwrapping (e.g. IPv4-mapped
    IPv6) and validation of the dialed IP;
  - per-hop redirect re-validation (at most 5 redirects).
- **Planned (M6 — Registry):** two-layer trust-list configuration (`allow_private_targets`, never
  relaxing metadata/link-local/loopback blocking) and authenticated private-repo tokens scoped to
  scheme + host + port (stripped on any origin change, never sent over non-HTTPS, never logged or
  cached).
- **Native WASM sandbox (`tzlint_plugin_host` / `wasmtime`):** plugin modules run under bounded
  engine limits (fuel/epoch interruption, memory limits, no WASI filesystem/network access), and
  the host/guest boundary decodes `TZLD` payloads with checked `rkyv::access`, refusing to
  re-enter a poisoned instance after a trap.
- **Browser/Node boundary (`tzlint_wasm`):** plugin metadata and responses cross a checked
  `TZLD` bridge with the same ABI validation as the native host; dictionaries are pin-verified
  before decompression. Because browser `WebAssembly` lacks fuel/epoch interruption, untrusted
  plugins should run in dedicated Workers with a host-side timeout that `terminate()`s the Worker
  and recreates it on overrun (see
  [`embedding.md`](embedding.md#worker-and-extension-architecture)).
- **Frozen ABI safety:** `AstCoreV1` / `MorphologyV1` are frozen little-endian layouts with an
  `OptionNodeId` sentinel; extension is additive-table only, and all untrusted inputs use checked
  `rkyv::access` (see [`design/abi-spec.md`](design/abi-spec.md)).
