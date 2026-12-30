//! rkyv wire envelopes for plugin metadata and lint responses.
//!
//! All types derive `Archive` and `Serialize` only (no `Deserialize`) so consumers read the
//! archived form in place. Every boundary read of externally produced bytes goes through
//! the checked `rkyv::access` helpers in this module.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use rkyv::util::AlignedVec;
use rkyv::{Archive, Serialize};

use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};

/// Severity of a diagnostic, encoded as a stable `u8` discriminant.
#[repr(u8)]
#[derive(Archive, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireSeverity {
    /// A lint error.
    Error = 0,
    /// A lint warning.
    Warning = 1,
    /// An informational diagnostic.
    Info = 2,
    /// A hint.
    Hint = 3,
}

/// Which languages a plugin or rule applies to.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum WireApplicability {
    /// Applies to every language.
    Universal,
    /// Applies only to the listed languages.
    Languages(Vec<Lang>),
}

/// An interface version requirement declared by a plugin.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct InterfaceRequirement {
    /// Interface name, e.g. `"ast-core"`.
    pub name: String,
    /// Required major version.
    pub major: u16,
    /// Required minor version.
    pub minor: u16,
}

/// Plugin metadata returned by the `tzlint_meta` export.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PluginMetaV1 {
    /// Stable rule identifier.
    pub rule_id: String,
    /// Human-readable rule description.
    pub description: String,
    /// Severity used when configuration does not override it.
    pub default_severity: WireSeverity,
    /// Interfaces this plugin requires.
    pub requires_interfaces: Vec<InterfaceRequirement>,
    /// AST node kinds this plugin consumes or emits.
    pub node_kinds: Vec<NodeKind>,
    /// Language applicability.
    pub applicability: WireApplicability,
    /// Plugin version string.
    pub plugin_version: String,
}

/// A suggested replacement for a diagnostic span.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct WireFix {
    /// Span to replace.
    pub span: Span,
    /// Replacement text.
    pub replacement: String,
}

/// One diagnostic returned by a plugin lint pass.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct WireDiagnostic {
    /// Rule that produced the diagnostic.
    pub rule_id: String,
    /// Diagnostic severity.
    pub severity: WireSeverity,
    /// Source span the diagnostic refers to.
    pub span: Span,
    /// Human-readable message.
    pub message: String,
    /// Suggested fixes.
    pub fixes: Vec<WireFix>,
}

/// The response returned by the `tzlint_lint` export.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LintResponseV1 {
    /// Diagnostics produced for the file.
    pub diagnostics: Vec<WireDiagnostic>,
    /// Optional plugin-level error; diagnostics may still be present.
    pub error: Option<String>,
}

/// Errors from encoding or checked decoding of an ABI archive.
#[derive(Debug)]
pub enum AbiError {
    /// Serialization failed.
    Encode(rkyv::rancor::Error),
    /// Checked access of an untrusted archive failed.
    Decode(rkyv::rancor::Error),
}

impl fmt::Display for AbiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(error) => write!(f, "failed to encode ABI archive: {error}"),
            Self::Decode(error) => write!(f, "failed to decode ABI archive: {error}"),
        }
    }
}

impl core::error::Error for AbiError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Encode(error) | Self::Decode(error) => Some(error),
        }
    }
}

/// Serialize plugin metadata into its frozen archive layout.
pub fn to_archive_meta(meta: &PluginMetaV1) -> Result<AlignedVec, AbiError> {
    rkyv::to_bytes::<rkyv::rancor::Error>(meta).map_err(AbiError::Encode)
}

/// Checked in-place access to archived plugin metadata.
pub fn access_meta(bytes: &[u8]) -> Result<&ArchivedPluginMetaV1, AbiError> {
    rkyv::access::<ArchivedPluginMetaV1, rkyv::rancor::Error>(bytes).map_err(AbiError::Decode)
}

/// Serialize a lint response into its frozen archive layout.
pub fn to_archive_response(response: &LintResponseV1) -> Result<AlignedVec, AbiError> {
    rkyv::to_bytes::<rkyv::rancor::Error>(response).map_err(AbiError::Encode)
}

/// Checked in-place access to an archived lint response.
pub fn access_response(bytes: &[u8]) -> Result<&ArchivedLintResponseV1, AbiError> {
    rkyv::access::<ArchivedLintResponseV1, rkyv::rancor::Error>(bytes).map_err(AbiError::Decode)
}

// ── Frozen-layout guards ─────────────────────────────────────────────────────────────
// Compile-time assertions on the archived record layout. Any field/type/order change that
// moves these sizes or alignments fails the build (not just the golden-byte tests).
const _: () = {
    use core::mem::{align_of, size_of};
    assert!(size_of::<ArchivedWireSeverity>() == 1);
    assert!(align_of::<ArchivedWireSeverity>() == 1);
    assert!(size_of::<ArchivedWireApplicability>() == 12);
    assert!(align_of::<ArchivedWireApplicability>() == 4);
    assert!(size_of::<ArchivedInterfaceRequirement>() == 12);
    assert!(align_of::<ArchivedInterfaceRequirement>() == 4);
    // rule_id(8) + description(8) + severity(1)+pad(3) + requires(8) + node_kinds(8)
    // + applicability(12) + plugin_version(8) = 56.
    assert!(size_of::<ArchivedPluginMetaV1>() == 56);
    assert!(align_of::<ArchivedPluginMetaV1>() == 4);
    // span(8) + replacement(8) = 16.
    assert!(size_of::<ArchivedWireFix>() == 16);
    assert!(align_of::<ArchivedWireFix>() == 4);
    // rule_id(8) + severity(1)+pad(3) + span(8) + message(8) + fixes(8) = 36.
    assert!(size_of::<ArchivedWireDiagnostic>() == 36);
    assert!(align_of::<ArchivedWireDiagnostic>() == 4);
    // diagnostics(8) + error(12) = 20.
    assert!(size_of::<ArchivedLintResponseV1>() == 20);
    assert!(align_of::<ArchivedLintResponseV1>() == 4);
};

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical_meta() -> PluginMetaV1 {
        PluginMetaV1 {
            rule_id: String::from("no-foo"),
            description: String::from("No foo"),
            default_severity: WireSeverity::Warning,
            requires_interfaces: vec![InterfaceRequirement {
                name: String::from("ast-core"),
                major: 1,
                minor: 0,
            }],
            node_kinds: vec![NodeKind::TEXT],
            applicability: WireApplicability::Languages(vec![Lang::JA]),
            plugin_version: String::from("0.1.0"),
        }
    }

    fn canonical_response() -> LintResponseV1 {
        LintResponseV1 {
            diagnostics: vec![
                WireDiagnostic {
                    rule_id: String::from("no-foo"),
                    severity: WireSeverity::Error,
                    span: Span::new(2, 5),
                    message: String::from("bad"),
                    fixes: vec![WireFix {
                        span: Span::new(2, 5),
                        replacement: String::from("ok"),
                    }],
                },
                WireDiagnostic {
                    rule_id: String::from("style"),
                    severity: WireSeverity::Info,
                    span: Span::new(0, 0),
                    message: String::from("note"),
                    fixes: Vec::new(),
                },
            ],
            error: Some(String::from("partial")),
        }
    }

    #[test]
    fn meta_roundtrips_through_checked_access() {
        let meta = canonical_meta();
        let bytes = to_archive_meta(&meta).unwrap();
        let archived = access_meta(&bytes).unwrap();
        assert_eq!(archived.rule_id.as_ref(), "no-foo");
        assert!(matches!(
            archived.default_severity,
            ArchivedWireSeverity::Warning
        ));
        assert_eq!(archived.requires_interfaces.len(), 1);
        assert_eq!(archived.node_kinds.len(), 1);
    }

    #[test]
    fn response_roundtrips_through_checked_access() {
        let response = canonical_response();
        let bytes = to_archive_response(&response).unwrap();
        let archived = access_response(&bytes).unwrap();
        assert_eq!(archived.diagnostics.len(), 2);
        assert_eq!(archived.diagnostics[0].fixes.len(), 1);
        assert_eq!(archived.error.as_ref().unwrap().as_ref(), "partial");
    }

    #[test]
    fn checked_access_rejects_malformed_and_truncated_buffers() {
        assert!(access_meta(&[0xFFu8; 16]).is_err());
        assert!(access_response(&[0xFFu8; 16]).is_err());

        let meta = canonical_meta();
        let meta_bytes = to_archive_meta(&meta).unwrap();
        for cut in [0, 1, 4, 8, meta_bytes.len() / 2, meta_bytes.len() - 1] {
            assert!(access_meta(&meta_bytes[..cut]).is_err());
        }

        let response = canonical_response();
        let response_bytes = to_archive_response(&response).unwrap();
        for cut in [
            0,
            1,
            4,
            8,
            response_bytes.len() / 2,
            response_bytes.len() - 1,
        ] {
            assert!(access_response(&response_bytes[..cut]).is_err());
        }

        let mut corrupted = response_bytes.to_vec();
        corrupted[0] = 0xAA;
        let _ = access_response(&corrupted);
    }

    #[test]
    fn golden_plugin_meta_layout_is_frozen() {
        let bytes = to_archive_meta(&canonical_meta()).unwrap();
        // The frozen PluginMetaV1 wire image of `canonical_meta()`. Regenerate ONLY on a
        // deliberate ABI change; accidental layout drift (field reorder, rkyv upgrade) fails.
        //
        // Out-of-line data first: InterfaceRequirement("ast-core",1,0) [12], NodeKind::TEXT
        // (17) [4], Lang::JA (0) [4]. Root ArchivedPluginMetaV1 (56 bytes) starts at 20:
        // rule_id inline "no-foo" (8), description inline "No foo" (8), severity Warning=1
        // + 3 pad, requires_interfaces ArchivedVec rel=-40 len=1, node_kinds ArchivedVec
        // rel=-36 len=1, applicability Languages tag=1 + ArchivedVec rel=-44 len=1,
        // plugin_version inline "0.1.0" (8). All relative pointers are 32-bit LE.
        #[rustfmt::skip]
        const EXPECTED: &[u8] = &[
            // InterfaceRequirement { name: "ast-core", major: 1, minor: 0 }
            97, 115, 116, 45, 99, 111, 114, 101, 1, 0, 0, 0,
            // NodeKind::TEXT = 17, Lang::JA = 0
            17, 0, 0, 0, 0, 0, 0, 0,
            // root: rule_id "no-foo" (inline, 0xFF sentinel), description "No foo"
            110, 111, 45, 102, 111, 111, 255, 255,
            78, 111, 32, 102, 111, 111, 255, 255,
            // default_severity = Warning(1) + 3 pad bytes
            1, 0, 0, 0,
            // requires_interfaces: rel=-40 (→ offset 0), len=1
            216, 255, 255, 255, 1, 0, 0, 0,
            // node_kinds: rel=-36 (→ offset 12), len=1
            220, 255, 255, 255, 1, 0, 0, 0,
            // applicability: Languages tag=1, vec rel=-44 (→ offset 16), len=1
            1, 0, 0, 0, 212, 255, 255, 255, 1, 0, 0, 0,
            // plugin_version "0.1.0" inline (0xFF padding)
            48, 46, 49, 46, 48, 255, 255, 255,
        ];

        assert_eq!(
            bytes.as_slice(),
            EXPECTED,
            "PluginMetaV1 wire layout changed — actual ({} bytes) = {:?}",
            bytes.len(),
            bytes.as_slice(),
        );
    }

    #[test]
    fn golden_lint_response_layout_is_frozen() {
        let bytes = to_archive_response(&canonical_response()).unwrap();
        // The frozen LintResponseV1 wire image of `canonical_response()`. Regenerate ONLY
        // on a deliberate ABI change; accidental layout drift fails here.
        //
        // Out-of-line data first: WireFix { span{2,5}, "ok" } [16], WireDiagnostic 0
        // [36] and 1 [36]. Root ArchivedLintResponseV1 (20 bytes) starts at 88:
        // diagnostics ArchivedVec rel=-72 len=2, error Some (tag=1) + inline "partial" (12).
        #[rustfmt::skip]
        const EXPECTED: &[u8] = &[
            // fix 0: span{2,5} + replacement "ok" inline (0xFF padding)
            2, 0, 0, 0, 5, 0, 0, 0, 111, 107, 255, 255, 255, 255, 255, 255,
            // diag 0: rule_id "no-foo", severity Error=0 + pad, span{2,5},
            // message "bad", fixes vec rel=-44 (→ offset 0), len=1
            110, 111, 45, 102, 111, 111, 255, 255,
            0, 0, 0, 0, 2, 0, 0, 0, 5, 0, 0, 0,
            98, 97, 100, 255, 255, 255, 255, 255,
            212, 255, 255, 255, 1, 0, 0, 0,
            // diag 1: rule_id "style", severity Info=2 + pad, span{0,0},
            // message "note", fixes vec rel=-64 (→ offset 16), len=0
            115, 116, 121, 108, 101, 255, 255, 255,
            2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            110, 111, 116, 101, 255, 255, 255, 255,
            192, 255, 255, 255, 0, 0, 0, 0,
            // root: diagnostics rel=-72 (→ offset 16), len=2
            184, 255, 255, 255, 2, 0, 0, 0,
            // error: Some tag=1 + "partial" inline (12 bytes)
            1, 0, 0, 0, 112, 97, 114, 116, 105, 97, 108, 255,
        ];

        assert_eq!(
            bytes.as_slice(),
            EXPECTED,
            "LintResponseV1 wire layout changed — actual ({} bytes) = {:?}",
            bytes.len(),
            bytes.as_slice(),
        );
    }
}
