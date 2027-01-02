//! `tzlint_abi` — the shared-memory plugin ABI (host + guest sides).
//!
//! Defines the rkyv transport, the fixed-layout interface directory, the calling
//! convention (`tzlint_meta`/`tzlint_alloc`/`tzlint_lint`), interface versioning, and the
//! `bytecheck` boundary rules: untrusted plugin **output** is read with checked
//! `rkyv::access`; the host-written AST read by a plugin uses `access_unchecked`.
//!
//! # `no_std`
//!
//! The crate is `#![no_std]` (alloc only) for normal and `wasm32` builds, matching
//! `tzlint_ast` and `tzlint_pdk`, so it can sit on the guest side of the plugin ABI.
//! Tests run under `std`.

#![cfg_attr(not(test), no_std)]
// `rkyv` derive macros generate `unsafe impl Portable`/`CheckBytes` for archived types,
// which is sound per rkyv's contract. The only hand-written `unsafe` is the narrowly scoped
// host-written AST carve-out in `boundary::access_host_ast_unchecked` (and its directory
// wrapper), guarded and documented per `abi-spec.md`; every untrusted read uses checked
// `rkyv::access`.
#![allow(unsafe_code)]

extern crate alloc;

/// The current plugin ABI version, stored in the interface directory header.
pub const ABI_VERSION: u32 = 1;

/// The guest export returning the plugin ABI version.
pub const EXPORT_ABI_VERSION: &str = "tzlint_abi_version";
/// The guest export returning the archived plugin metadata.
pub const EXPORT_META: &str = "tzlint_meta";
/// The guest export allocating a host-visible buffer.
pub const EXPORT_ALLOC: &str = "tzlint_alloc";
/// The guest export freeing a host-visible buffer.
pub const EXPORT_FREE: &str = "tzlint_free";
/// The guest export running a lint pass over a request directory.
pub const EXPORT_LINT: &str = "tzlint_lint";

/// Pack a WASM pointer and length into one return value.
///
/// The low 32 bits hold `ptr`; the high 32 bits hold `len`. This is portable across
/// native and `wasm32` hosts.
#[inline]
#[must_use]
pub const fn pack_ptr_len(ptr: u32, len: u32) -> u64 {
    ((len as u64) << 32) | (ptr as u64)
}

/// Unpack a packed WASM `(ptr, len)` value produced by [`pack_ptr_len`].
#[inline]
#[must_use]
pub const fn unpack_ptr_len(packed: u64) -> (u32, u32) {
    (packed as u32, (packed >> 32) as u32)
}

pub mod boundary;
pub mod dir;
pub mod wire;

pub use boundary::{
    AST_CORE_MAJOR, AST_CORE_MINOR, BoundaryError, LINT_RESPONSE_MAJOR, LINT_RESPONSE_MINOR,
    LOCALE_MAJOR, LOCALE_MINOR, MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR, PLUGIN_META_MAJOR,
    PLUGIN_META_MINOR, RUN_CONFIG_MAJOR, RUN_CONFIG_MINOR, access_host_ast_unchecked,
    encode_meta_directory, encode_response_directory, read_untrusted_ast, read_untrusted_locale,
    read_untrusted_meta, read_untrusted_morphology, read_untrusted_response,
    read_untrusted_run_config,
};
pub use dir::{
    DIR_ENTRY_SIZE, DIR_HEADER_SIZE, DIR_MAGIC, DIR_NAME_LEN, DIR_PAYLOAD_ALIGN, DirError,
    IFACE_AST_CORE, IFACE_LINT_RESPONSE, IFACE_LOCALE, IFACE_MORPHOLOGY, IFACE_PLUGIN_META,
    IFACE_RUN_CONFIG, InterfaceDirEntry, InterfaceDirHeader, InterfaceDirView,
    InterfaceDirectoryBuilder,
};
pub use rkyv::util::AlignedVec;
pub use wire::{
    AbiError, ActiveRuleConfig, ArchivedActiveRuleConfig, ArchivedLintResponseV1, ArchivedLocaleV1,
    ArchivedPluginMetaV1, ArchivedRunConfigV1, ArchivedWireRuleMeta, InterfaceRequirement,
    LintResponseV1, LocaleV1, PluginMetaV1, RunConfigV1, WireApplicability, WireDiagnostic,
    WireFix, WireRuleMeta, WireSeverity, access_locale, access_meta, access_response,
    access_run_config, to_archive_locale, to_archive_meta, to_archive_response,
    to_archive_run_config,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_unpack_ptr_len_roundtrip_and_edges() {
        let cases = [
            (0u32, 0u32),
            (1, 0),
            (0, 1),
            (0x1234_5678, 0x9ABC_DEF0),
            (u32::MAX, u32::MAX),
            (u32::MAX, 0),
            (0, u32::MAX),
        ];
        for (ptr, len) in cases {
            let packed = pack_ptr_len(ptr, len);
            assert_eq!(packed as u32, ptr, "low 32 bits hold ptr");
            assert_eq!((packed >> 32) as u32, len, "high 32 bits hold len");
            assert_eq!(unpack_ptr_len(packed), (ptr, len));
        }
    }

    #[test]
    fn abi_constants_match_contract() {
        assert_eq!(ABI_VERSION, 1);
        assert_eq!(EXPORT_ABI_VERSION, "tzlint_abi_version");
        assert_eq!(EXPORT_META, "tzlint_meta");
        assert_eq!(EXPORT_ALLOC, "tzlint_alloc");
        assert_eq!(EXPORT_FREE, "tzlint_free");
        assert_eq!(EXPORT_LINT, "tzlint_lint");
    }
}
