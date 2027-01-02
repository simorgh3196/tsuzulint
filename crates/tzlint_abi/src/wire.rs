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

/// Metadata for one rule inside a multi-rule plugin pack.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct WireRuleMeta {
    /// Stable rule identifier.
    pub rule_id: String,
    /// Human-readable rule description.
    pub description: String,
    /// Severity used when configuration does not override it.
    pub default_severity: WireSeverity,
    /// Whether this rule is enabled when no explicit run configuration is supplied.
    pub default_enabled: bool,
    /// Interfaces this rule requires.
    pub requires_interfaces: Vec<InterfaceRequirement>,
    /// AST node kinds this rule consumes or emits.
    pub node_kinds: Vec<NodeKind>,
    /// Language applicability.
    pub applicability: WireApplicability,
}

/// Plugin metadata returned by the `tzlint_meta` export.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PluginMetaV1 {
    /// Plugin version string.
    pub plugin_version: String,
    /// Rules provided by this plugin pack.
    pub rules: Vec<WireRuleMeta>,
}

/// One active rule configuration supplied by the host for a lint pass.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ActiveRuleConfig {
    /// Rule identifier to run.
    pub rule_id: String,
    /// Effective severity requested by host configuration.
    pub severity: WireSeverity,
    /// Optional JSON options for this rule.
    pub options_json: Option<String>,
}

/// Run configuration returned by the `run-config` interface in a request directory.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct RunConfigV1 {
    /// Active rules to run for this pass.
    pub active_rules: Vec<ActiveRuleConfig>,
}

/// Diagnostic locale supplied by the `locale` interface in a request directory.
#[derive(Archive, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LocaleV1 {
    /// Resolved BCP-47 message-language tag (e.g. `"ja"`, `"en"`).
    pub message_language: String,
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
#[non_exhaustive]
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

/// Serialize a run configuration into its frozen archive layout.
pub fn to_archive_run_config(config: &RunConfigV1) -> Result<AlignedVec, AbiError> {
    rkyv::to_bytes::<rkyv::rancor::Error>(config).map_err(AbiError::Encode)
}

/// Checked in-place access to an archived run configuration.
pub fn access_run_config(bytes: &[u8]) -> Result<&ArchivedRunConfigV1, AbiError> {
    rkyv::access::<ArchivedRunConfigV1, rkyv::rancor::Error>(bytes).map_err(AbiError::Decode)
}

/// Serialize a diagnostic locale into its frozen archive layout.
pub fn to_archive_locale(locale: &LocaleV1) -> Result<AlignedVec, AbiError> {
    rkyv::to_bytes::<rkyv::rancor::Error>(locale).map_err(AbiError::Encode)
}

/// Checked in-place access to an archived diagnostic locale.
pub fn access_locale(bytes: &[u8]) -> Result<&ArchivedLocaleV1, AbiError> {
    rkyv::access::<ArchivedLocaleV1, rkyv::rancor::Error>(bytes).map_err(AbiError::Decode)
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
    // rule_id(8) + description(8) + severity(1)+default_enabled(1)+pad(2)
    // + requires(8) + node_kinds(8) + applicability(12) = 48.
    assert!(size_of::<ArchivedWireRuleMeta>() == 48);
    assert!(align_of::<ArchivedWireRuleMeta>() == 4);
    // plugin_version(8) + rules(8) = 16.
    assert!(size_of::<ArchivedPluginMetaV1>() == 16);
    assert!(align_of::<ArchivedPluginMetaV1>() == 4);
    // rule_id(8) + severity(1)+pad(3) + options_json(12) = 24.
    assert!(size_of::<ArchivedActiveRuleConfig>() == 24);
    assert!(align_of::<ArchivedActiveRuleConfig>() == 4);
    // active_rules(8) = 8.
    assert!(size_of::<ArchivedRunConfigV1>() == 8);
    assert!(align_of::<ArchivedRunConfigV1>() == 4);
    // message_language(8) = 8.
    assert!(size_of::<ArchivedLocaleV1>() == 8);
    assert!(align_of::<ArchivedLocaleV1>() == 4);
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
            plugin_version: String::from("0.1.0"),
            rules: vec![
                WireRuleMeta {
                    rule_id: String::from("no-foo"),
                    description: String::from("No foo"),
                    default_severity: WireSeverity::Warning,
                    default_enabled: true,
                    requires_interfaces: vec![InterfaceRequirement {
                        name: String::from("ast-core"),
                        major: 1,
                        minor: 0,
                    }],
                    node_kinds: vec![NodeKind::TEXT],
                    applicability: WireApplicability::Languages(vec![Lang::JA]),
                },
                WireRuleMeta {
                    rule_id: String::from("no-bar"),
                    description: String::from("No bar"),
                    default_severity: WireSeverity::Info,
                    default_enabled: false,
                    requires_interfaces: vec![
                        InterfaceRequirement {
                            name: String::from("ast-core"),
                            major: 1,
                            minor: 0,
                        },
                        InterfaceRequirement {
                            name: String::from("morphology"),
                            major: 1,
                            minor: 0,
                        },
                    ],
                    node_kinds: vec![NodeKind::PARAGRAPH],
                    applicability: WireApplicability::Languages(vec![Lang::JA]),
                },
            ],
        }
    }

    fn canonical_run_config() -> RunConfigV1 {
        RunConfigV1 {
            active_rules: vec![
                ActiveRuleConfig {
                    rule_id: String::from("no-foo"),
                    severity: WireSeverity::Warning,
                    options_json: Some(String::from(r#"{"limit":3}"#)),
                },
                ActiveRuleConfig {
                    rule_id: String::from("no-bar"),
                    severity: WireSeverity::Error,
                    options_json: None,
                },
            ],
        }
    }

    fn canonical_locale() -> LocaleV1 {
        LocaleV1 {
            message_language: String::from("ja"),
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
        assert_eq!(archived.plugin_version.as_ref(), "0.1.0");
        assert_eq!(archived.rules.len(), 2);
        let first = archived.rules.first().unwrap();
        assert_eq!(first.rule_id.as_ref(), "no-foo");
        assert!(matches!(
            first.default_severity,
            ArchivedWireSeverity::Warning
        ));
        assert!(first.default_enabled);
        assert_eq!(first.requires_interfaces.len(), 1);
        assert_eq!(first.node_kinds.len(), 1);
        let second = archived.rules.get(1).unwrap();
        assert_eq!(second.rule_id.as_ref(), "no-bar");
        assert!(!second.default_enabled);
        assert_eq!(second.requires_interfaces.len(), 2);
    }

    #[test]
    fn run_config_roundtrips_through_checked_access() {
        let config = canonical_run_config();
        let bytes = to_archive_run_config(&config).unwrap();
        let archived = access_run_config(&bytes).unwrap();
        assert_eq!(archived.active_rules.len(), 2);
        let first = archived.active_rules.first().unwrap();
        assert_eq!(first.rule_id.as_ref(), "no-foo");
        assert!(matches!(first.severity, ArchivedWireSeverity::Warning));
        assert_eq!(
            first.options_json.as_ref().map(|value| value.as_str()),
            Some(r#"{"limit":3}"#)
        );
        let second = archived.active_rules.get(1).unwrap();
        assert_eq!(second.rule_id.as_ref(), "no-bar");
        assert!(matches!(second.severity, ArchivedWireSeverity::Error));
        assert!(second.options_json.as_ref().is_none());
    }

    #[test]
    fn locale_roundtrips_through_checked_access() {
        let locale = canonical_locale();
        let bytes = to_archive_locale(&locale).unwrap();
        let archived = access_locale(&bytes).unwrap();
        assert_eq!(archived.message_language.as_ref(), "ja");

        for tag in ["", "en", "en-US", "ko-KR", "日本語"] {
            let locale = LocaleV1 {
                message_language: String::from(tag),
            };
            let bytes = to_archive_locale(&locale).unwrap();
            let archived = access_locale(&bytes).unwrap();
            assert_eq!(archived.message_language.as_ref(), tag);
        }
    }

    #[test]
    fn response_roundtrips_through_checked_access() {
        let response = canonical_response();
        let bytes = to_archive_response(&response).unwrap();
        let archived = access_response(&bytes).unwrap();
        assert_eq!(archived.diagnostics.len(), 2);
        assert_eq!(archived.diagnostics.first().unwrap().fixes.len(), 1);
        assert_eq!(archived.error.as_ref().unwrap().as_ref(), "partial");
    }

    #[test]
    fn checked_access_rejects_malformed_and_truncated_buffers() {
        assert!(access_meta(&[0xFFu8; 16]).is_err());
        assert!(access_run_config(&[0xFFu8; 16]).is_err());
        assert!(access_locale(&[0xC3, 0x28, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
        assert!(access_response(&[0xFFu8; 16]).is_err());

        let meta = canonical_meta();
        let meta_bytes = to_archive_meta(&meta).unwrap();
        for cut in [0, 1, 4, 8, meta_bytes.len() / 2, meta_bytes.len() - 1] {
            assert!(access_meta(&meta_bytes[..cut]).is_err());
        }

        let config = canonical_run_config();
        let config_bytes = to_archive_run_config(&config).unwrap();
        for cut in [0, 1, 4, 8, config_bytes.len() / 2, config_bytes.len() - 1] {
            assert!(access_run_config(&config_bytes[..cut]).is_err());
        }

        let locale = canonical_locale();
        let locale_bytes = to_archive_locale(&locale).unwrap();
        for cut in [0, 1, 4, locale_bytes.len() / 2, locale_bytes.len() - 1] {
            assert!(access_locale(&locale_bytes[..cut]).is_err());
        }
        let mut corrupted_locale = locale_bytes.to_vec();
        corrupted_locale[0] = 0xC3;
        corrupted_locale[1] = 0x28;
        assert!(access_locale(&corrupted_locale).is_err());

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
    fn golden_locale_layout_is_frozen() {
        let bytes = to_archive_locale(&canonical_locale()).unwrap();
        // The frozen LocaleV1 wire image of `canonical_locale()` (`"ja"`).
        // Regenerate ONLY on a deliberate ABI change; accidental layout drift fails here.
        #[rustfmt::skip]
        const EXPECTED: &[u8] = &[
            // message_language: inline "ja" + 0xFF padding (8 bytes)
            106, 97, 255, 255, 255, 255, 255, 255,
        ];

        assert_eq!(
            bytes.as_slice(),
            EXPECTED,
            "LocaleV1 wire layout changed — actual ({} bytes) = {:?}",
            bytes.len(),
            bytes.as_slice(),
        );
    }

    #[test]
    fn golden_plugin_meta_layout_is_frozen() {
        let bytes = to_archive_meta(&canonical_meta()).unwrap();
        // The frozen PluginMetaV1 wire image of `canonical_meta()` (a two-rule pack).
        // Regenerate ONLY on a deliberate ABI change; accidental layout drift fails here.
        //
        // Out-of-line data first: shared interface/kind/language tables, then the two
        // ArchivedWireRuleMeta records (48 bytes each: rule_id, description, severity,
        // default_enabled, requires_interfaces vec, node_kinds vec, applicability), then the
        // ArchivedPluginMetaV1 root (16 bytes: plugin_version, rules vec).
        #[rustfmt::skip]
        const EXPECTED: &[u8] = &[
            97, 115, 116, 45, 99, 111, 114, 101, 1, 0, 0, 0, 17, 0, 0, 0,
            0, 0, 0, 0, 109, 111, 114, 112, 104, 111, 108, 111, 103, 121, 0, 0,
            97, 115, 116, 45, 99, 111, 114, 101, 1, 0, 0, 0, 138, 0, 0, 0,
            232, 255, 255, 255, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,
            110, 111, 45, 102, 111, 111, 255, 255, 78, 111, 32, 102, 111, 111, 255, 255,
            1, 1, 0, 0, 172, 255, 255, 255, 1, 0, 0, 0, 176, 255, 255, 255,
            1, 0, 0, 0, 1, 0, 0, 0, 168, 255, 255, 255, 1, 0, 0, 0,
            110, 111, 45, 98, 97, 114, 255, 255, 78, 111, 32, 98, 97, 114, 255, 255,
            2, 0, 0, 0, 156, 255, 255, 255, 2, 0, 0, 0, 172, 255, 255, 255,
            1, 0, 0, 0, 1, 0, 0, 0, 164, 255, 255, 255, 1, 0, 0, 0,
            48, 46, 49, 46, 48, 255, 255, 255, 152, 255, 255, 255, 2, 0, 0, 0,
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
    fn golden_run_config_layout_is_frozen() {
        let bytes = to_archive_run_config(&canonical_run_config()).unwrap();
        // The frozen RunConfigV1 wire image of `canonical_run_config()`.
        // Regenerate ONLY on a deliberate ABI change; accidental layout drift fails here.
        //
        // Out-of-line options string first, then the two ArchivedActiveRuleConfig records
        // (24 bytes each: rule_id, severity, options_json) and the 8-byte root vec header.
        #[rustfmt::skip]
        const EXPECTED: &[u8] = &[
            123, 34, 108, 105, 109, 105, 116, 34, 58, 51, 125, 0, 110, 111, 45, 102,
            111, 111, 255, 255, 1, 0, 0, 0, 1, 0, 0, 0, 139, 0, 0, 0,
            228, 255, 255, 255, 110, 111, 45, 98, 97, 114, 255, 255, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 208, 255, 255, 255,
            2, 0, 0, 0,
        ];

        assert_eq!(
            bytes.as_slice(),
            EXPECTED,
            "RunConfigV1 wire layout changed — actual ({} bytes) = {:?}",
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
