//! `tzlint_abi` — the shared-memory plugin ABI (host + guest sides).
//!
//! Defines the rkyv transport, the interface directory, the calling convention
//! (`tzlint_meta`/`tzlint_alloc`/`tzlint_lint`), interface versioning, and the
//! `bytecheck` boundary rules: untrusted plugin **output** is read with checked
//! `rkyv::access`; the host-written AST read by a plugin uses `access_unchecked`.
//! The chosen encoding (rkyv vs `MsgPack`) is confirmed by the M0 spike before freezing.
//!
//! # `no_std`
//!
//! The crate is `no_std` (alloc only when the host/guest sides land) for normal and `wasm32`
//! builds, matching `tzlint_ast` and `tzlint_pdk`, so it can sit on the guest side of the plugin
//! ABI. Tests run under `std`.
//!
//! TODO(M3): implement host/guest sides on wasmtime per `docs/abi-spec.md`.

#![cfg_attr(not(test), no_std)]
